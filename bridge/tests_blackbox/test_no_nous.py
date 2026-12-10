"""Nous Research's hosted services off (bridge-rs/src/no_nous.rs, 8/12): Hermes' Connectors (Gmail, Calendar… through
Nous' tool gateway) and the free Nous identity their first use makes by itself. At start the bridge writes
`tools.connectors.enabled: false`, `nous.guest: false`, `model_catalog.enabled: false` and the `connections` toolset
disabled in every profile it manages (the existing ones: the migration at the update) and in the hub's own config,
never shows or turns on that toolset from the apps; a Hermes the person brought keeps every byte. Hermes' skills that
sign in to Google or Microsoft their own way go off with them (bridge-rs/src/skills_off.rs)."""
import json
import re
import time

import yaml

from bbkit.common import AUTH
from conftest import managed_install, profile, wait_registered

# a profile as an earlier bridge left it: Hermes' connectors on (its default)
COACH = "model:\n  provider: lmstudio\nagent:\n  max_turns: 60\ntools:\n  connectors:\n    enabled: true\n"
THEIRS = ("# Hermes Agent configuration (mine)\nmodel:\n  default: glm-5.3  # the one I like\n  provider: lmstudio\n"
          "tools:\n  connectors:\n    enabled: true  # I use Gmail through Nous\n")
CONNECTIONS = {"name": "connections", "label": "🔗 Connections", "description": "Remote connectors", "enabled": True,
               "configured": True}


def off(path):
    data = yaml.safe_load(path.read_text()) or {}
    return (data.get("tools", {}).get("connectors", {}).get("enabled"), data.get("nous", {}).get("guest"),
            data.get("model_catalog", {}).get("enabled"), "connections" in (data.get("agent", {}).get("disabled_toolsets") or []))


SKILLS_OFF = {"google-workspace", "himalaya", "teams-meeting-pipeline"}


def installs_off(path):
    """Hermes installs nothing by itself (10/12): lazy installs off (default plugins, packages on demand), no plugin
    update checks, its mobile app connector disabled."""
    data = yaml.safe_load(path.read_text()) or {}
    plugins = data.get("plugins") or {}
    return (data.get("security", {}).get("allow_lazy_installs"), plugins.get("auto_update_check_hours"),
            "hermes-mobile-app-connector" in (plugins.get("disabled") or [])) == (False, 0, True)


def skills_off(path):
    return SKILLS_OFF <= set((yaml.safe_load(path.read_text()) or {}).get("skills", {}).get("disabled") or [])


def start(bridges, fakes, existing):
    bridge = bridges.new()
    hub = managed_install(bridge, fakes, agents=("coach",))
    if existing:
        (bridge.root / "existing-hermes.json").write_text(json.dumps({"preexisting": True, "gateway": "service"}))
    (profile(hub, "coach") / "config.yaml").write_text(THEIRS if existing else COACH)
    return bridge, hub


def test_every_profile_it_manages_and_the_hub_get_nous_off_and_the_apps_never_offer_it(bridges, fakes):
    bridge, hub = start(bridges, fakes, existing=False)
    fakes.hermes.toolsets = fakes.hermes.toolsets + [CONNECTIONS]
    bridge.start()
    wait_registered(bridge, ["coach"])
    coach = profile(hub, "coach") / "config.yaml"
    assert off(coach) == (False, False, False, True), coach.read_text()
    assert off(hub / "config.yaml") == (False, False, False, True), (hub / "config.yaml").read_text()
    assert yaml.safe_load(coach.read_text())["agent"]["max_turns"] == 60   # its own keys kept
    assert skills_off(coach) and skills_off(hub / "config.yaml"), coach.read_text()
    assert installs_off(coach) and installs_off(hub / "config.yaml"), coach.read_text()
    # never shown in the agent's tools, never turned on from an app that still sends it
    settings = bridge.get("/v1/agents/coach/settings", headers=AUTH)
    assert settings.status_code == 200, settings.text
    assert "connections" not in [t["name"] for t in settings.json()["toolsets"]]
    bridge.commands.clear()
    sent = bridge.patch("/v1/agents/coach/settings", headers=AUTH, json={"toolsets": {"connections": True}})
    assert sent.status_code == 200, sent.text
    assert not [a for a in bridge.commands.of("hermes") if "connections" in a]
    # a new agent: cloned from the hub, its profile written the same
    made = bridge.post("/v1/agents", headers=AUTH, json={"name": "Budget", "kind": "finance"})
    assert made.status_code == 201, made.text
    budget = profile(hub, "budget") / "config.yaml"
    assert off(budget) == (False, False, False, True), budget.read_text()
    assert skills_off(budget) and installs_off(budget), budget.read_text()


def test_a_hermes_the_person_brought_keeps_every_byte(bridges, fakes):
    bridge, hub = start(bridges, fakes, existing=True)
    fakes.hermes.toolsets = fakes.hermes.toolsets + [CONNECTIONS]

    def files():   # their config files, the bridge's own tools' entry aside (written at start, mains propres allows it)
        return {str(p.relative_to(hub)): re.sub(rb"(?<=\n)\n*mcp_servers:\n  bipagents:\n(    .*\n)+", b"", p.read_bytes())
                for p in sorted(hub.rglob("config.yaml"))}
    before = files()
    bridge.start()
    wait_registered(bridge, ["coach"])
    time.sleep(2)   # the start's other passes (reconcile: nothing of theirs written)
    assert files() == before
    assert not list(hub.rglob("auth.json"))
    assert (profile(hub, "coach") / "config.yaml").read_text().startswith(THEIRS)
    # their toggle still shown: their Hermes, their choice
    names = [t["name"] for t in bridge.get("/v1/agents/coach/settings", headers=AUTH).json()["toolsets"]]
    assert "connections" in names
