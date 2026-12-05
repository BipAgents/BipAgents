"""Not a test of the suite: the bridge of the APPS' real-condition journeys (docs/release-journeys.md, « Conditions
réelles »): BipAgentsUITests/ReleaseJourneysRoutesTests on the iPhone simulator, android/.../journeys/
ReleaseJourneysRoutesTest under Robolectric. Run by scripts/release-routes.py (or by hand, as serve_journeys.py):

    BRIDGE_CMD="<release bipbridge> serve" JOURNEYS_OUT=/tmp/routes.json python -m pytest serve_journeys_routes.py -q -s

The journeys' bridge (bbkit/journeys.py: agent « Vie ») as a home install has it: its tailnet address AND its LAN door,
each behind bbkit/route_proxy.py, so the phones' tests can cut the tailnet (`down`: reset at once; `blackhole`: never
answered) or slow every answer (`delay`), through the control port. What the checks need is on it: Vie in the group
« Perso » (the home's sections, « Déplacer vers… »), Léa's page in the Carnet (« Sœur, vit à Lyon »), and the scripted
model's `#page` (a page in the reply). Writes `JOURNEYS_OUT` once the bridge answers:

    {"url": "http://127.0.0.1:<port>"  (the bridge itself, for the tests' own calls « from another device »),
     "tailnet": "http(s)://localhost:<port>", "door": "https://127.0.0.1:<port>", "control": "http://127.0.0.1:<port>",
     "tailnet_ca": "<PEM>" (JOURNEYS_TAILNET_TLS=1: the iPhone's, which pairs with an https address only),
     "key", "agent": "vie", "thread", "group": "Perso", "carnet": {"question": "léa lyon", "answer": "Lyon"},
     "pairing": {<the install's QR code: bridgeURL = the tailnet, lan = the door>}, "log", "routes_log"}

then serves until `JOURNEYS_OUT + ".done"` appears (or `JOURNEYS_MINUTES`, default 60). `<JOURNEYS_OUT>.route.json`
is rewritten every 2 s with the proxy's state (its counters, what the app still asked the dead tailnet): the runner
reads it into its report."""
import json
import os
import time
from pathlib import Path

from bbkit.common import AUTH, BRIDGE_KEY
from bbkit.journeys import AGENT, journey_bridge
from bbkit.route_proxy import RouteProxy, tailnet_certificate

GROUP = "Perso"


def test_serve_routes(bridges, fakes, tmp_path):
    # the iPhone takes a QR code with an https address only: its tailnet in HTTPS (a test CA the runner adds to the
    # simulator); Android's debug build pairs with http too
    tls, ca = tailnet_certificate(tmp_path / "tailnet") if os.environ.get("JOURNEYS_TAILNET_TLS") == "1" else (None, "")
    proxy = RouteProxy(tailnet_tls=tls).start()
    journey = journey_bridge(bridges, fakes, word_gap=float(os.environ.get("JOURNEYS_WORD_GAP", "0.12")),
                             name="journeys-routes", routes=proxy)
    bridge = journey.bridge
    # the home's sections: Vie in a group (agent_groups.rs), as « Déplacer vers… › Perso » puts it
    put = bridge.put(f"/v1/agents/{AGENT}/group", headers=AUTH, json={"group": GROUP})
    assert put.status_code == 200, put.text
    listed = bridge.get("/v1/agents", headers=AUTH).json()
    assert [a.get("group") for a in listed["agents"] if a["id"] == AGENT] == [GROUP], listed
    assert listed["bridge"]["lan"]["url"] == proxy.door_url, listed["bridge"]   # the door announced: the proxy's front
    # the Carnet: Léa's page, as Vie writes it (the people journeys' J47/J50 page)
    assert bridge.patch("/v1/notebook/settings", headers=AUTH, json={"language": "fr"}).status_code == 200
    journey.mcp("/v1/agent-tools/mcp", "notebook_write",
                {"page": "Léa Martin", "kind": "person", "aliases": ["Léa"], "facts": ["Sœur, vit à Lyon"]})
    pairing = journey.pairing()
    assert pairing["bridgeURL"] == proxy.tailnet_url and pairing["lan"]["url"] == proxy.door_url, pairing
    target = Path(os.environ.get("JOURNEYS_OUT", "/tmp/routes.json"))
    state = Path(str(target) + ".route.json")
    out = {"url": bridge.url, "tailnet": proxy.tailnet_url, "door": proxy.door_url, "control": proxy.control_url,
           "key": BRIDGE_KEY, "agent": AGENT, "thread": journey.thread, "group": GROUP,
           "carnet": {"question": "léa lyon", "answer": "Lyon"}, "pairing": pairing, "log": str(bridge.log_path),
           "routes_log": str(state), "tailnet_ca": ca}
    target.write_text(json.dumps(out))
    print(f"\n[journeys-routes] {json.dumps(out)}", flush=True)
    done = Path(str(target) + ".done")
    deadline = time.time() + 60 * float(os.environ.get("JOURNEYS_MINUTES", "60"))
    try:
        while not done.exists() and time.time() < deadline:
            state.write_text(json.dumps({**proxy.state(), "events": list(proxy.events)}))
            time.sleep(2)
        state.write_text(json.dumps({**proxy.state(), "events": list(proxy.events)}))
        assert bridge.running, bridge.log_tail(80)
    finally:
        proxy.stop()
