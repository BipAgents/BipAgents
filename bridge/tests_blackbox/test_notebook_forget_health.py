"""« Note que je suis allergique aux noix », then « oublie ça » (22/12: 4 times out of 4 the line stayed and the agent
said it was gone). A health text is filed apart, in the private health part when an agent holds the person's health,
else in « À ranger »: the agent that filed it takes it back, looked at on the disk; another agent changes nothing and is
told the same words whether something is kept there or not. Scripted, no model."""
import json

import pytest
from bbkit.common import AUTH
from bbkit.mcp import call as mcp_call, give_token, text_of
from conftest import managed_install, profile, wait_registered

pytestmark = pytest.mark.usefixtures("engine")   # on Hermes and on the Rust engine
NUTS = "Allergique aux noix"


def tool(bridge, agent, name, **arguments):
    # each change of an agent's tools writes its entry anew: its token given again
    token = f"{agent}-token-" + "x" * 30
    give_token(bridge, agent, token)
    return text_of(mcp_call(bridge, name, arguments, token=token))


def write(bridge, agent, **arguments):
    return tool(bridge, agent, "notebook_write", page="Toi", **arguments)


def remove(bridge, agent, old):
    return write(bridge, agent, fix=[{"old": old, "new": ""}])


def on_disk(bridge, text):
    """The pages that hold it now (the history apart: its versions are how a change is taken back)."""
    root = bridge.state_dir / "notebook"
    return [str(p.relative_to(root)) for p in root.rglob("*.md") if "history" not in p.parts and text in p.read_text()]


@pytest.mark.parametrize("health", [False, True], ids=["no_health_agent", "health_agent"])
def test_forget_this_takes_the_health_fact_off_the_disk(bridges, fakes, health):
    bridge = bridges.new()
    agents = ["vie", "budget", "coach"]
    home = managed_install(bridge, fakes, agents=agents)
    for name in agents:
        (profile(home, name) / "SOUL.md").write_text(f"Tu es {name.title()}.\n")
    bridge.start()
    wait_registered(bridge, agents)
    assert bridge.patch("/v1/notebook/settings", json={"language": "fr"}, headers=AUTH).status_code == 200
    if health:
        on = bridge.patch("/v1/agents/coach/settings", headers=AUTH, json={"health": True})
        assert on.status_code == 200, on.text
    nobody = remove(bridge, "vie", NUTS)
    assert write(bridge, "vie", kind="self", facts=[NUTS]) == "Saved apart (health): not in the shared part."
    where = on_disk(bridge, NUTS)
    assert where == (["private/Toi.md"] if health else ["carnet/À ranger.md"]), where

    # an agent without access: nothing changed, nothing learnt, by a correction nor by « forget »
    assert remove(bridge, "budget", NUTS) == nobody and on_disk(bridge, NUTS) == where
    unseen = write(bridge, "budget", forget=["Allergique au pollen"])
    assert write(bridge, "budget", forget=[NUTS]) == unseen and "Don't say it is erased" in unseen
    # (« Carnet » or « Notebook », by the agent's language)
    assert tool(bridge, "budget", "notebook_search", words="allergique noix").startswith("Nothing found in the ")
    # … while the person has its card
    cards = json.loads((bridge.state_dir / "notebook" / "state.json").read_text())["cards"]
    assert [c["state"] for c in cards if c["card"] == "forget"] == ["open"]

    # « oublie ça » by the agent that noted it: gone, and never told as erased everywhere
    assert remove(bridge, "vie", NUTS) == nobody and "Don't say it is erased" in nobody
    assert on_disk(bridge, NUTS) == []
    # what is left is the history: the person's confirmation takes it too
    preview = bridge.post("/v1/notebook/forget/preview", params={"lang": "fr"}, json={"texts": [NUTS], "page": "Toi"},
                          headers=AUTH).json()
    assert {"text": "Historique du Carnet"} in preview["places"], preview
    done = bridge.post("/v1/notebook/forget/confirm", json={"token": preview["token"]}, headers=AUTH)
    assert done.status_code == 200, done.text
    root = bridge.state_dir / "notebook"
    assert not [p for p in root.rglob("*") if p.is_file() and NUTS in p.read_text()]
