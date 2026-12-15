"""« Navigateur rapide » (bridge-rs/src/fast_browser.rs, Alex 3/12): on a Hermes the person brought (« J'ai déjà
Hermes »), `PUT /v1/fast-browser {on}` gives each of their agents the offer's browser entry and skill, their files
otherwise as they were, comments and order kept; off puts every file of their Hermes back byte for byte. An agent that
already has the bridge's browser has it taken over and put back. Not shown on an install whose Hermes is BipAgents' own."""
import json
import re
import time

import yaml

from bbkit.common import AUTH
from conftest import managed_install, profile, wait_registered

VIE = ("# Hermes Agent configuration (mine)\nmodel:\n  default: glm-5.3  # the one I like\n  provider: lmstudio\n\n"
       "# my servers\nmcp_servers:\n  # notes\n  notion:\n    command: npx\n    args:\n    - notion-mcp\n\n"
       "tools:\n  # mine\n  order_first: []\n\nagent:\n  max_turns: 60\n")
CUISINE = ("model:\n  provider: lmstudio\nmcp_servers:\n  stealth:\n    command: podman\n"
           "    args: [exec, -i, bipagents-browser-cuisine, /opt/stealth/mcp.sh]\n")


def files(home):
    """Every file of the person's Hermes home (the bridge's empty lock files aside), by path; the address of the
    bridge's own tools' entry left out (another port and version stamp after a test bridge's restart)."""
    def read(p):
        return re.sub(rb"url: http://127\.0\.0\.1:\d+/v1/agent-tools/mcp\S*", b"url: BRIDGE", p.read_bytes())
    return {str(p.relative_to(home)): (read(p) if p.is_file() else b"/")
            for p in sorted(home.rglob("*")) if not p.name.startswith(".bipagents-profile.lock")}


def start(bridges, fakes, existing=True, vie=VIE):
    bridge = bridges.new()
    hub = managed_install(bridge, fakes, agents=("vie", "cuisine"))
    if existing:
        (bridge.root / "existing-hermes.json").write_text(json.dumps({"preexisting": True, "gateway": "service"}))
    bridge.config.setdefault("browser", {}).update({"enabled": True, "runtime": "podman"})
    (profile(hub, "vie") / "config.yaml").write_text(vie)
    (profile(hub, "cuisine") / "config.yaml").write_text(CUISINE)
    bridge.start()
    wait_registered(bridge, ["vie", "cuisine"])
    time.sleep(2)   # the start's other passes (reconcile: nothing of theirs written)
    return bridge, hub


def test_on_gives_their_agents_the_browser_and_off_puts_their_hermes_back(bridges, fakes):
    bridge, hub = start(bridges, fakes)
    vie, cuisine = profile(hub, "vie"), profile(hub, "cuisine")
    theirs = files(hub)
    registered = (vie / "config.yaml").read_text()
    cuisine_registered = (cuisine / "config.yaml").read_text()   # the bridge's tools' entry added at start
    assert "bipagents:" in registered and registered.startswith(VIE.split("\nmcp_servers:")[0])
    assert bridge.get("/v1/fast-browser").status_code == 401
    got = bridge.get("/v1/fast-browser", headers=AUTH).json()
    assert {k: got[k] for k in ("shown", "on", "agents")} == {"shown": True, "on": False, "agents": []}
    assert got["offer"]["yes"] == "Oui", got   # offered while never answered

    on = bridge.put("/v1/fast-browser", headers=AUTH, json={"on": True}, timeout=60)
    assert on.status_code == 200, on.text
    assert on.json()["on"] is True
    assert sorted(on.json()["agents"], key=lambda a: a["id"]) == [{"id": "cuisine", "state": "adopted"},
                                                                    {"id": "vie", "state": "on"}]
    text = (vie / "config.yaml").read_text()
    # their lines as they were, comments and order kept; only the browser's entry added in their mcp_servers block
    assert text.startswith("# Hermes Agent configuration (mine)\nmodel:\n  default: glm-5.3  # the one I like\n"), text
    assert "# my servers\nmcp_servers:\n  # notes\n  notion:\n" in text and text.endswith("\nagent:\n  max_turns: 60\n"), text
    stealth = yaml.safe_load(text)["mcp_servers"]["stealth"]
    assert stealth["command"].endswith("bip-browser-mcp") and stealth["args"] == [str(bridge.data / "browsers" / "vie" / "mcp.json")]
    assert stealth["call_context"] is True and stealth["tools"]["exclude"] == ["get_instance_state"]
    assert "browser" not in yaml.safe_load(text)    # no browser section of theirs: no vault_only added
    # the browser's main tools in view, not behind Hermes' tool search (only: their tools section had none)
    defer = yaml.safe_load(text)["tools"]["tool_search"]["defer"]
    assert set(defer) == {"!mcp__stealth__" + name for name in (
        "navigate", "get_page_content", "get_page_links", "click_element", "type_text", "select_option", "take_screenshot"
    )}
    assert "tools:\n  # mine\n  order_first: []\n  tool_search:\n" in text, text
    assert "visible-browser" in (vie / "skills" / "visible-browser" / "SKILL.md").read_text()
    # the bridge's browser it had (its container): taken over, the offer's entry in its place
    assert cuisine_registered.startswith(CUISINE)
    assert yaml.safe_load((cuisine / "config.yaml").read_text())["mcp_servers"]["stealth"]["command"].endswith("bip-browser-mcp")
    assert not any("tools" in a and "browser" in a for a in bridge.commands.of("hermes"))
    assert json.loads((bridge.data / "browsers" / "vie" / "mcp.json").read_text())["idle"] == 600
    assert bridge.get("/v1/fast-browser", headers=AUTH).json()["on"] is True
    # its Bureau
    desktop = bridge.get("/v1/agents/vie/desktop/state", headers=AUTH)
    assert desktop.status_code != 404, desktop.text

    # a restart: still on, nothing of theirs changed by the start's passes
    with_it = files(hub)
    bridge.stop()
    bridge.start()
    time.sleep(3)
    import difflib
    now = files(hub)
    assert now == with_it, {k: "".join(difflib.unified_diff(with_it.get(k, b"").decode().splitlines(True),
                                                            now.get(k, b"").decode().splitlines(True)))
                            for k in set(now) | set(with_it) if now.get(k) != with_it.get(k)}
    assert bridge.get("/v1/fast-browser", headers=AUTH).json()["on"] is True

    bridge.commands.clear()
    off = bridge.put("/v1/fast-browser", headers=AUTH, json={"on": False}, timeout=60)
    assert off.status_code == 200 and off.json() == {"shown": True, "on": False, "agents": []}   # answered: no offer
    assert files(hub) == theirs, "their Hermes byte for byte as before"
    assert ["--user", "stop", "bipagents-browser-vie"] in bridge.commands.of("systemctl")


def test_not_offered_on_an_install_of_its_own_hermes(bridges, fakes):
    bridge, _ = start(bridges, fakes, existing=False)
    assert bridge.get("/v1/fast-browser", headers=AUTH).json() == {"shown": False, "on": False, "agents": []}
    refused = bridge.put("/v1/fast-browser", headers=AUTH, json={"on": True})
    assert refused.status_code == 409
    assert bridge.put("/v1/fast-browser", headers=AUTH, json={"on": "yes"}).status_code == 422


def test_the_installers_browser_add_writes_nothing_in_their_hermes(bridges, fakes):
    """`bipagents browser add --all` (the installer's last step, installer/bipinstall/__main__.py) on a Hermes the
    person brought: the bridge's side of each browser made ready, nothing written in their profiles (3/12: it wrote
    the browser's entry, `browser.cdp_url`, `vault_only`, the skill and ran `tools enable browser` there). The
    switch above writes those when they turn it on."""
    bridge, hub = start(bridges, fakes)
    bridge.stop()
    theirs = files(hub)
    bridge.commands.clear()
    out = bridge.cli("browser", "add", "--all")
    assert out.returncode == 0, out.stderr
    assert files(hub) == theirs
    assert not any(a[-4:] == ["enable", "browser", "--platform", "api_server"] for a in bridge.commands.of("hermes"))
    assert (bridge.data / "browsers" / "vie" / "mcp.json").exists()   # its browser made ready on the bridge's side


def test_offered_once_and_the_answer_kept(bridges, fakes):
    """The bridge offers « Navigateur rapide » once (Alex 4/12): `offer` in the setting with its words in the app's
    language, until the person answers; « Pas maintenant » keeps the answer (a restart too), the switch stays."""
    bridge, hub = start(bridges, fakes)
    theirs = files(hub)
    offer = bridge.get("/v1/fast-browser?lang=en", headers=AUTH).json()["offer"]
    assert offer["yes"] == "Yes" and offer["no"] == "Not now" and len(offer["line"]) <= 90
    assert bridge.get("/v1/fast-browser?lang=de", headers=AUTH).json()["offer"]["no"] == "Nicht jetzt"
    assert bridge.get("/v1/fast-browser?lang=nl", headers=AUTH).json()["offer"]["no"] == "Niet nu"
    assert bridge.post("/v1/fast-browser/offer", headers=AUTH, json={"answer": "maybe"}).status_code == 422
    no = bridge.post("/v1/fast-browser/offer?lang=en", headers=AUTH, json={"answer": "no"})
    assert no.status_code == 200 and no.json() == {"shown": True, "on": False, "agents": []}, no.text
    assert files(hub) == theirs, "« Pas maintenant »: nothing of theirs written"
    bridge.stop()
    bridge.start()
    time.sleep(2)
    assert "offer" not in bridge.get("/v1/fast-browser", headers=AUTH).json()


def test_yes_to_the_offer_turns_it_on(bridges, fakes):
    bridge, hub = start(bridges, fakes)
    yes = bridge.post("/v1/fast-browser/offer", headers=AUTH, json={"answer": "yes"}, timeout=60)
    assert yes.status_code == 200, yes.text
    assert yes.json()["on"] is True and "offer" not in yes.json()
    assert "!mcp__stealth__navigate" in (profile(hub, "vie") / "config.yaml").read_text()
    # off from Réglages afterwards: still never offered again
    bridge.put("/v1/fast-browser", headers=AUTH, json={"on": False}, timeout=60)
    assert "offer" not in bridge.get("/v1/fast-browser", headers=AUTH).json()


def test_not_offered_without_a_hermes_of_their_own(bridges, fakes):
    bridge, _ = start(bridges, fakes, existing=False)
    assert "offer" not in bridge.get("/v1/fast-browser?lang=fr", headers=AUTH).json()
    assert bridge.post("/v1/fast-browser/offer", headers=AUTH, json={"answer": "yes"}).status_code == 409
    # nothing to answer nor to turn off here: refused, nothing written
    assert bridge.post("/v1/fast-browser/offer", headers=AUTH, json={"answer": "no"}).status_code == 409
    assert bridge.put("/v1/fast-browser", headers=AUTH, json={"on": False}).status_code == 409
    assert not (bridge.data / "fast-browser.json").exists()


# What the installer's `browser add --all` wrote into an agent of theirs before 3/12 (Alex's aibox): the bridge's own
# browser entry, Hermes' `browser.cdp_url` and `vault_only`, `platform_toolsets` from `tools enable browser`; no
# `tools:` section (Hermes' own config.yaml has none: lab of 4/12): the setting adds one and takes it away.
OLD_VIE = ("# Hermes Agent configuration (mine)\nbrowser:\n  inactivity_timeout: 120\n  cdp_url: http://127.0.0.1:19601\n"
           "  vault_only: true\nmodel:\n  default: glm-5.3  # the one I like\n  provider: lmstudio\n\n"
           "# my servers\nmcp_servers:\n  stealth:\n    command: /opt/old/bip-browser-mcp\n    args:\n"
           "    - /opt/old/browsers/vie/mcp.json\n    connect_timeout: 90\n  # notes\n  notion:\n    command: npx\n"
           "platform_toolsets:\n  api_server:\n  - browser\n")


def test_an_agent_the_old_installer_wired_and_its_state_back_after_off(bridges, fakes):
    """The state of a « J'ai déjà Hermes » installed before 3/12: on adds no second entry (one `stealth`, one
    `vault_only`, one `tool_search`), a restart keeps it, off gives back that state byte for byte (the old installer's
    entries stay: they are theirs now). The switch shows off before: it lacks what makes the browser fast."""
    bridge, hub = start(bridges, fakes, vie=OLD_VIE)
    vie = profile(hub, "vie")
    theirs = files(hub)
    assert bridge.get("/v1/fast-browser", headers=AUTH).json()["on"] is False
    on = bridge.put("/v1/fast-browser", headers=AUTH, json={"on": True}, timeout=60)
    assert {"id": "vie", "state": "adopted"} in on.json()["agents"], on.text
    text = (vie / "config.yaml").read_text()
    for key in ("\n  stealth:\n", "vault_only:", "tool_search:", "cdp_url:", "\n  bipagents:\n", "\ntools:\n"):
        assert text.count(key) == 1, (key, text)
    data = yaml.safe_load(text)
    assert data["mcp_servers"]["stealth"]["call_context"] is True
    assert "!mcp__stealth__navigate" in data["tools"]["tool_search"]["defer"]
    with_it = files(hub)
    bridge.stop()
    bridge.start()
    time.sleep(3)
    assert files(hub) == with_it
    off = bridge.put("/v1/fast-browser", headers=AUTH, json={"on": False}, timeout=60)
    assert off.status_code == 200
    assert files(hub) == theirs, "the old installer's state byte for byte"
