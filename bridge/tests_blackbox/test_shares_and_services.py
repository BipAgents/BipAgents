"""Read-only data between agents (1.2: the person's own agents by default, « Isoler » aside; `bipbridge shares-mounts`) and the services (MCP servers)
connected to an agent from the app's catalog (`/v1/tool-catalog`, `/v1/agents/{id}/services…`) — tests/test_shares.py
and test_services.py, over HTTP; the profiles' changes go through the fake `hermes`."""
import json

import yaml

from bbkit.common import AUTH
from bbkit.servers import wait_until
from conftest import managed_install, profile, servers, wait_registered


def sandboxed(bridges, fakes):
    """vie and wellness run their tools in Hermes' docker sandbox, budget on this machine."""
    bridge = bridges.new()
    bridge.config["agents"].pop("Wellness")
    hub = managed_install(bridge, fakes, agents=("vie", "wellness", "budget"), isolated=True)
    for name, terminal in (("vie", "docker"), ("wellness", "docker"), ("budget", "local")):
        volumes = '\n  docker_volumes:\n    - "/home/x/photos:/photos:ro"' if name == "vie" else ""
        profile(hub, name).joinpath("config.yaml").write_text(f"terminal:\n  backend: {terminal}{volumes}\n")
    return bridge, hub


def volumes_now(hub, agent):
    """The docker volumes `agent`'s profile has now, None when none was set yet. The bridge writes them itself, as
    Hermes' `config set` does (config.yaml, and the `.env` variable Hermes mirrors them in), never through a `hermes`
    command: 2.2 s each in Hermes 0.23.5, one per agent whose mounts change at each creation (2/12)."""
    data = yaml.safe_load((profile(hub, agent) / "config.yaml").read_text()) or {}
    return (data.get("terminal") or {}).get("docker_volumes")


def mirrored(hub, agent):
    """The volumes in the profile's `.env` (`TERMINAL_DOCKER_VOLUMES`, JSON in double quotes as Hermes writes it)."""
    for line in (profile(hub, agent) / ".env").read_text().splitlines():
        if line.startswith("TERMINAL_DOCKER_VOLUMES="):
            return json.loads(json.loads(line.split("=", 1)[1]))
    return None


def no_volumes_command(bridge):
    return not any(args[3:5] == ["config", "set"] and args[5:6] == ["terminal.docker_volumes"]
                   for args in bridge.commands.of("hermes"))


def test_the_agents_in_a_sandbox_read_each_others_shares_until_one_is_isolated(bridges, fakes):
    """1.2 (« Isoler », rules.rs): the person's own agents in a sandbox read each other's shared folder by default (the
    choice of `/v1/agent-shares`, gone with 1.2, is no more); an isolated one reads none and none reads it."""
    bridge, hub = sandboxed(bridges, fakes)
    bridge.start()
    wait_registered(bridge, ["vie", "wellness", "budget"])
    assert bridge.get("/v1/agent-shares", headers=AUTH).status_code == 404
    root = bridge.state_dir / "shares"
    # Wellness writes in /partage, Vie reads it read-only, and the other way round; the person's own mount is kept.
    vie = ["/home/x/photos:/photos:ro", f"{root}/vie:/partage:z", f"{root}/wellness:/lecture/wellness:ro,z"]
    assert wait_until(lambda: volumes_now(hub, "vie") == vie, timeout=20), (volumes_now(hub, "vie"),
                                                                               bridge.log_tail(4000))
    assert volumes_now(hub, "wellness") == [f"{root}/wellness:/partage:z", f"{root}/vie:/lecture/vie:ro,z"]
    assert mirrored(hub, "vie") == vie and no_volumes_command(bridge)
    assert (root / "wellness").is_dir() and oct((root / "wellness").stat().st_mode & 0o777) == "0o777", (
        sorted(p.name for p in root.iterdir()) if root.exists() else None, bridge.log_tail(6000))
    assert (hub / "profiles" / "vie" / "skills" / "shared-data" / "SKILL.md").exists()
    # Wellness isolated: the mounts go, the person's stays.
    bridge.commands.clear()
    isolate = bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": "wellness", "on": True})
    assert isolate.status_code == 200, isolate.text
    assert wait_until(lambda: volumes_now(hub, "vie") == ["/home/x/photos:/photos:ro"], timeout=20), \
        volumes_now(hub, "vie")
    assert volumes_now(hub, "wellness") == []
    assert not (hub / "profiles" / "vie" / "skills" / "shared-data").exists()


def test_vie_reads_the_health_agent_unless_the_person_isolates_it(bridges, fakes):
    """Alex 05/12: « Vie lit Wellness » (Oura, Garmin, the night's sleep, written by Wellness's routines at 07:40 and
    08:20) came back empty with 1.2: the health agent was closed by rule (53e919aee). Now it has no rule of its own:
    not isolated, Vie's sandbox mounts Wellness's folder read-only; isolated by the person (« Isoler cet agent ? »
    Oui), the mount goes and Vie is told why in plain words (never « pas joignable »); taken out, the same mount comes
    back and what Wellness had shared is there as it was. Red before: never mounted while Wellness had « Santé »."""
    from test_sandbox import TOKENS, call, give_tokens
    bridge, hub = sandboxed(bridges, fakes)
    health = bridge.state_dir / "health"
    health.mkdir(parents=True, exist_ok=True)
    (health / "agents.json").write_text(json.dumps({"agents": ["wellness"], "categories": {"wellness": ["sleep"]}}))
    root = bridge.state_dir / "shares"
    (root / "wellness").mkdir(parents=True, exist_ok=True)
    (root / "wellness" / "sommeil.csv").write_text("nuit;6h46")
    bridge.start()
    wait_registered(bridge, ["vie", "wellness", "budget"])
    mounted = f"{root}/wellness:/lecture/wellness:ro,z"
    assert wait_until(lambda: mounted in (volumes_now(hub, "vie") or []), timeout=20), (
        volumes_now(hub, "vie"), bridge.log_tail(4000))
    give_tokens(bridge, ["vie", "wellness"])
    text, failed = call(bridge, "vie", "shared_files_list")
    assert not failed and "Shared with you by Wellness (agent `wellness`, at /lecture/wellness" in text, text
    assert "sommeil.csv" in text and "isolated" not in text, text
    # isolated by the person: no mount, and Vie knows it is a setting
    isolate = bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": "wellness", "on": True})
    assert isolate.status_code == 200, isolate.text
    assert wait_until(lambda: mounted not in (volumes_now(hub, "vie") or []), timeout=20), volumes_now(hub, "vie")
    give_tokens(bridge, ["vie", "wellness"])
    text, failed = call(bridge, "vie", "shared_files_list")
    assert not failed and "/lecture/wellness" not in text, text
    assert "Not read by you while isolated" in text and "Wellness (agent `wellness`)" in text, text
    text, failed = call(bridge, "vie", "shared_files_get", agent="wellness", path="sommeil.csv")
    assert failed and "Wellness is isolated: you can change that on its page." in text, text
    assert "joignable" not in text, text
    # its « Santé » stayed with it; taken out: the same mount, what it shared as it was
    assert json.loads((health / "agents.json").read_text())["agents"] == ["wellness"]
    assert bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": "wellness", "on": False}).status_code == 200
    assert wait_until(lambda: mounted in (volumes_now(hub, "vie") or []), timeout=20), volumes_now(hub, "vie")
    assert (root / "wellness" / "sommeil.csv").read_text() == "nuit;6h46"
    give_tokens(bridge, ["vie", "wellness"])
    text, failed = call(bridge, "vie", "shared_files_list")
    assert not failed and "sommeil.csv" in text and "isolated" not in text, text


def test_only_agents_in_a_sandbox_take_part(bridges, fakes):
    bridge, hub = sandboxed(bridges, fakes)
    bridge.start()
    wait_registered(bridge, ["vie", "wellness", "budget"])
    assert wait_until(lambda: volumes_now(hub, "wellness") is not None, timeout=20)
    # Budget runs its tools on this machine: no shared folder of its own, nothing it reads, nothing read of it
    assert volumes_now(hub, "budget") is None
    assert not any("budget" in v for v in volumes_now(hub, "vie") + volumes_now(hub, "wellness"))
    assert not (bridge.state_dir / "shares" / "budget").exists()


def test_routes_on_a_bridge_without_hermes(bridge):
    # (1.2: the read-only data between agents follows « Isoler »; `/v1/agent-shares` is gone)
    assert bridge.get("/v1/agent-shares", headers=AUTH).status_code == 404
    assert bridge.put("/v1/agent-shares", headers=AUTH, json={"reads": [{"reader": "wellness", "source": "x"}]}
                      ).status_code in (404, 405)


def test_deleting_an_agent_stops_the_others_reading_it(bridges, fakes):
    bridge, hub = sandboxed(bridges, fakes)
    bridge.start()
    wait_registered(bridge, ["vie", "wellness", "budget"])
    root = bridge.state_dir / "shares"
    assert wait_until(lambda: f"{root}/wellness:/lecture/wellness:ro,z" in (volumes_now(hub, "vie") or []), timeout=20), (
        volumes_now(hub, "vie"), (bridge.state_dir / "agent-rules.json").read_text(), bridge.log_tail(6000))
    bridge.commands.clear()
    assert bridge.delete("/v1/agents/wellness", headers=AUTH).status_code == 204
    assert wait_until(lambda: volumes_now(hub, "vie") == ["/home/x/photos:/photos:ro"], timeout=20), \
        volumes_now(hub, "vie")
    assert not (root / "wellness").exists()


def test_an_agent_set_up_by_hand_mounts_its_folders_itself(bridges, fakes):
    """Vie in a container of its own: the bridge writes nothing in it, its start script mounts what `shares-mounts`
    lists, and the administrator's command runs when that changed."""
    bridge, hub = sandboxed(bridges, fakes)
    flag = bridge.root / "applied.txt"
    bridge.config["agents"]["vie"] = {"hermes_url": fakes.down.url, "hermes_key": "v" * 32, "shares": "external",
                                      "shares_apply": f"echo {{agent}} >> {flag}"}
    bridge.start()
    wait_registered(bridge, ["wellness", "budget"])
    root = bridge.state_dir / "shares"
    # (1.2: Vie and Wellness read each other by default)
    assert wait_until(lambda: flag.exists() and flag.read_text() == "vie\n", timeout=20)
    out = bridge.cli("shares-mounts", "--agent", "vie")
    # and its outbox (what send_files_to_agent gives to another agent), made open to its container's user
    outbox = bridge.state_dir / "envoi" / "vie"
    assert out.returncode == 0 and out.stdout == (
        f"-v\n{root}/vie:/partage:z\n-v\n{root}/wellness:/lecture/wellness:ro,z\n-v\n{outbox}:/envoi:z\n"), out.stdout
    assert outbox.is_dir() and oct(outbox.stat().st_mode & 0o777) == "0o777"
    assert bridge.cli("shares-mounts", "--agent", "wellness").stdout == (
        f"-v\n{root}/wellness:/partage:z\n-v\n{root}/vie:/lecture/vie:ro,z\n")
    assert bridge.cli("shares-mounts").returncode == 2
    assert not any(args[:2] == ["-p", "vie"] for args in bridge.commands.of("hermes"))   # nothing written in its config
    assert flag.read_text() == "vie\n"                                                    # run once: nothing changed since


# -- connected services -----------------------------------------------------------------------------------------------

def maison(bridges, fakes, isolated=False):
    bridge = bridges.new()
    hub = managed_install(bridge, fakes, agents=("maison",), isolated=True)
    folder = profile(hub, "maison")
    if isolated:
        bridge.config["agents"]["maison"].update(isolated=True, python=["/opt/py"], hermes_home=str(folder))
    bridge.start()
    wait_registered(bridge, ["maison"])
    return bridge, folder


def test_the_catalog(bridge):
    services = bridge.get("/v1/tool-catalog", headers=AUTH).json()["services"]
    assert [s["id"] for s in services] == ["home_assistant", "github"]   # « Autre service » gone with 1.2
    assert set(services[0]) == {"id", "label", "description", "icon", "personal", "fields", "maker", "steps"}
    # the pages to open: the person's own Home Assistant, GitHub's page that makes a key, its name filled in
    assert [s["step"] for s in services[0]["steps"]] == ["mcp_server", "key"]
    assert all(s["url"].startswith("{address}/") for s in services[0]["steps"])
    key = services[1]["steps"][0]["url"]
    assert key.startswith("https://github.com/settings/personal-access-tokens/new?name=BipAgents&")
    assert services[0]["fields"][1] == {"id": "token", "label": "Jeton d'accès longue durée", "secret": True}
    assert bridge.get("/v1/tool-catalog").status_code == 401


def test_a_service_with_a_token_needs_the_agents_own_space(bridges, fakes):
    bridge, folder = maison(bridges, fakes)
    body = {"catalog": "home_assistant", "address": "homeassistant.local:8123", "token": "ha-secret"}
    bridge.commands.clear()
    refused = bridge.post("/v1/agents/maison/services", headers=AUTH, json=body)
    assert refused.status_code == 409 and refused.json() == {"detail": {"code": "cannot_hold",
                                                                         "agents": {"maison": "not_configured"}}}
    assert bridge.commands.of("hermes") == [] and not (folder / ".env").exists()
    # « Autre service » (any address) is gone with 1.2: refused, nothing written
    gone = bridge.post("/v1/agents/maison/services", headers=AUTH,
                       json={"catalog": "custom", "name": "Météo", "address": "https://meteo.example/mcp"})
    assert gone.status_code == 400 and gone.json() == {"detail": "unknown service"}
    assert "meteo" not in servers(folder)
    assert bridge.post("/v1/agents/wellness/services", headers=AUTH, json=body).status_code == 404


def test_the_token_goes_to_the_env_file_never_on_a_command_line(bridges, fakes):
    bridge, folder = maison(bridges, fakes, isolated=True)
    bridge.commands.clear()
    result = bridge.post("/v1/agents/maison/services", headers=AUTH, json={
        "catalog": "home_assistant", "name": "ha", "address": "http://ha.local:8123", "token": "ha-secret"})
    assert result.status_code == 201 and result.json()["catalog"] == "home_assistant"
    assert result.json()["url"] == "http://ha.local:8123/api/mcp"
    commands = bridge.commands.of("hermes")
    assert all("ha-secret" not in " ".join(c) for c in commands)
    assert "MCP_HOME_ASSISTANT_API_KEY=ha-secret" in (folder / ".env").read_text()   # its catalog id: no name field
    assert oct((folder / ".env").stat().st_mode & 0o777) == "0o600"
    entry = servers(folder)["home_assistant"]
    assert entry["headers"] == {"Authorization": "Bearer ${MCP_HOME_ASSISTANT_API_KEY}"}
    assert "trust" not in entry                                       # Home Assistant stays direct
    (folder / "config.yaml").write_text("mcp_servers:\n  ha:\n    url: http://ha.local:8123/api/mcp\n"
                                        "  garmin:\n    command: uvx\n")
    settings = bridge.get("/v1/agents/maison/settings", headers=AUTH).json()
    assert settings["services"] == [{"name": "ha", "url": "http://ha.local:8123/api/mcp", "command": None, "enabled": True,
                                     "catalog": "home_assistant"},
                                    {"name": "garmin", "url": None, "command": "uvx", "enabled": True, "catalog": None}]
    bridge.commands.rule("hermes", ["-p", "maison", "mcp", "test", "ha"],
                         stdout="  Transport: HTTP\n  ✓ Connected (318ms)\n  ✓ Tools discovered: 7\n")
    tested = bridge.post("/v1/agents/maison/services/ha/test", headers=AUTH)
    assert tested.json() == {"ok": True, "message": None, "tools": 7}
    bridge.commands.rule("hermes", ["-p", "maison", "mcp", "test", "garmin"],
                         stdout="  ✗ Connection refused: uvx not found\n")
    assert bridge.post("/v1/agents/maison/services/garmin/test", headers=AUTH).json() == {
        "ok": False, "message": "Connection refused: uvx not found", "tools": None}
    bridge.commands.clear_rules()
    bridge.commands.rule("hermes", ["-p", "maison", "mcp", "test"], exit=1, stderr="boom")
    failed = bridge.post("/v1/agents/maison/services/ha/test", headers=AUTH).json()
    assert failed["ok"] is False and failed["tools"] is None and "boom" in failed["message"]
    removed = bridge.delete("/v1/agents/maison/services/garmin", headers=AUTH)
    assert removed.status_code == 204
    assert "garmin" not in servers(folder)
    assert bridge.delete("/v1/agents/maison/services/nope", headers=AUTH).status_code == 404
    assert bridge.post("/v1/agents/maison/services/nope/test", headers=AUTH).status_code == 404


def test_what_the_form_must_hold(bridges, fakes):
    bridge, _ = maison(bridges, fakes, isolated=True)
    for body, detail in (({"catalog": "github"}, "Jeton personnel GitHub is required"),
                         ({"catalog": "custom", "name": "x", "address": "https://x.org/mcp"}, "unknown service"),
                         ({"catalog": "nope"}, "unknown service")):
        resp = bridge.post("/v1/agents/maison/services", headers=AUTH, json=body)
        assert resp.status_code == 400 and resp.json() == {"detail": detail}, body
    github = bridge.post("/v1/agents/maison/services", headers=AUTH, json={"catalog": "github", "token": "t"})
    assert github.json()["url"] == "https://api.githubcopilot.com/mcp"


def test_linked_profile_tool_is_testable_but_only_editable_at_the_computer(bridges, fakes):
    b = bridges.new()
    hub = managed_install(b, fakes, agents=("local",), rust_agent=True, isolated=True)
    folder = profile(hub, "local")
    b.config["agents"]["local"].update(isolated=True, python=["/opt/py"], hermes_home=str(folder))
    b.start()
    wait_registered(b, ["local"])
    (b.state_dir / "home-link").write_text("{")
    script = folder / "bin-local" / "tool.sh"
    script.parent.mkdir()
    original = """test "$1" = label && test "$LOCAL" = "$(cat "$(dirname "$0")/value")" || exit 1
pwd > "$(dirname "$0")/cwd"
read -r init
echo '{"id":1,"result":{}}'
read -r initialized
read -r request
echo '{"id":2,"result":{"tools":[{"name":"status"}]}}'
"""
    script.write_text(original)
    value = script.with_name("value")
    value.write_text("original")
    spec = {"command": "/bin/sh", "args": [str(script), "label"], "env": {"LOCAL": "$MCP_GITHUB_API_KEY"}}
    cfg = folder / "config.yaml"
    data = yaml.safe_load(cfg.read_text())
    data["mcp_servers"]["local_tool"] = spec
    cfg.write_text(yaml.safe_dump(data))
    with (folder / ".env").open("a") as out:
        out.write("\nMCP_GITHUB_API_KEY=original\n")
    url = "/v1/agents/local/services"
    assert b.post(url + "/local_tool/test", headers=AUTH).json()["tools"] == 1
    # started outside the folder the agent writes in: a module left there is never picked up
    assert not script.with_name("cwd").read_text().startswith(str(folder / "workspace"))
    change = {"command": "other", "args": ["other"], "env": {"LOCAL": "other"}}
    settings = b.patch("/v1/agents/local/settings", headers=AUTH,
                       json={"soul": "Test assistant", "mcp_servers": {"local_tool": change, "new_tool": change}})
    assert settings.status_code == 200, settings.text
    assert "new_tool" not in servers(folder) and servers(folder)["local_tool"] == spec
    gone = b.delete(url + "/local_tool", headers=AUTH)
    assert gone.status_code == 409
    assert gone.json() == {"detail": "this tool was installed by hand: remove it on the computer"}
    assert b.post(url, headers=AUTH, json={"catalog": "custom", "command": "other"}).status_code == 400
    broken = b.post(url, headers=AUTH, json={"catalog": "home_assistant", "address": "test.invalid",
                                             "token": "first\nSECOND=value"})
    assert broken.status_code == 400 and broken.json() == {"detail": "the key must be a single line"}
    assert b.post(url, headers=AUTH, json={"catalog": "home_assistant", "address": "test.invalid",
                                         "token": "test", **spec}).status_code == 201
    assert "command" not in servers(folder)["home_assistant"]
    assert servers(folder)["local_tool"] == spec and script.read_text() == original
    assert b.post(url + "/local_tool/test", headers=AUTH).json()["tools"] == 1
    # a write refused after the key's: the service and its key both come back as they were
    before = cfg.read_text(), (folder / ".env").read_text()
    blocked = folder / ".config.yaml.bipagents-tmp"
    blocked.mkdir()
    assert b.post(url, headers=AUTH, json={"catalog": "github", "token": "new"}).status_code == 500
    assert b.delete(url + "/home_assistant", headers=AUTH).status_code == 500
    assert before == (cfg.read_text(), (folder / ".env").read_text())
    blocked.rmdir()
    # the person's own key, though the tool reads the same variable: it works as on a computer not linked
    assert b.post(url, headers=AUTH, json={"catalog": "github", "token": "new"}).status_code == 201
    value.write_text("new")
    assert b.post(url + "/local_tool/test", headers=AUTH).json()["tools"] == 1
    assert b.delete(url + "/github", headers=AUTH).status_code == 204
    assert "MCP_GITHUB_API_KEY" not in (folder / ".env").read_text() and servers(folder)["local_tool"] == spec


def test_an_empty_or_damaged_link_is_shown_and_removed(bridges):
    """A power cut while linking: the sandbox is imposed, so the app shows the computer as linked and can unlink it."""
    b = bridges.new()
    b.start()
    link = b.state_dir / "home-link"
    url = "/v1/device-keys/account"
    assert b.get(url, headers=AUTH).json()["linked"] is False
    for left in ("", "{", "[]", '{"account": "x"}'):
        link.write_text(left)
        assert b.get(url, headers=AUTH).json() == {"linked": True, "account": None}, left
        gone = b.delete(url, headers=AUTH)
        assert gone.status_code == 200 and gone.json() == {"linked": False}, gone.text
        assert not link.exists() and b.get(url, headers=AUTH).json()["linked"] is False
    link.symlink_to("nowhere")
    assert b.delete(url, headers=AUTH).status_code == 200 and not link.is_symlink()
    assert b.delete(url, headers=AUTH).status_code == 200
