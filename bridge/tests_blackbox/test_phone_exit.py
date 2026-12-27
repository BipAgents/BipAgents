"""The phone exit (bridge-rs/src/phone_exit/, docs/phone-exit.md protocol v1, behind `[phone_exit] enabled`): the card
« Passer par mon téléphone pour <site> ? » (the agent's `ask_phone_exit`, or the browser tool's `ASK` on a challenge
page), its answers (once, no; 1.2: an older app's « always » is a plain once), the session the phone then carries (HELLO / WELCOME), streams carried byte for
byte within their windows, every refusal before the phone is asked (no session, an address, a local name, another
port, no phone: never the datacenter instead), the refusal's reason kept for the browser tool (`WHY`), the phone's own
refusal and pause (Wi-Fi only), the ClientHello's server name, Chrome's preconnects, the limits per session across
reconnections (idle, time), the kill switches (Arrêter on the phone, Settings, the bridge), the journal and the Boîte."""
import asyncio
import hashlib
import json
import os
import threading
import time

import httpx
import pytest

from bbkit.common import AUTH, BRIDGE_KEY, app_turn, boite_items, sse, tasks
from bbkit.mcp import call, give_token, rpc, text_of
from bbkit.phone_exit import END, PAUSE, RESUME, SESSIONS, FakePhone, client_hello, echo_server, exit_stream, hub_line
from bbkit.servers import wait_until
from bbkit.ws import InvalidStatus, open_ws

TOKEN = "phone-debug-token-" + "p" * 24
SITE = "phone.example"
HOST = "site.phone.example"


def exit_bridge(bridges, name="bridge", **extra):
    bridge = bridges.new(name)
    bridge.config["phone_exit"] = {"enabled": True, "token_sha256": hashlib.sha256(TOKEN.encode()).hexdigest(),
                                   "start_wait_seconds": 0.5, **extra}
    bridge.start()
    give_token(bridge)
    return bridge


def sock(bridge) -> str:
    return str(bridge.state_dir / "phone-exit" / "hub.sock")


def start_session(bridge, sites=(SITE,), agent="wellness") -> dict:
    answer = bridge.post("/v1/exit/sessions", headers=AUTH, json={"agent": agent, "sites": list(sites)})
    assert answer.status_code == 200, answer.text
    return answer.json()["session"]


def cards(bridge) -> list:
    return [c for c in bridge.get("/v1/approvals", headers=AUTH).json()["items"] if c["run_id"].startswith("bip-exit-")]


def wait_for(check, timeout=10.0):
    end = time.time() + timeout
    while time.time() < end:
        found = check()
        if found:
            return found
        time.sleep(0.1)
    return check()


async def with_phone(bridge, steps, sessions, judge=lambda h, p: None, token=TOKEN):
    """Runs `steps(phone, received)` with a fake phone carrying `sessions` and a local echo server as every site."""
    server, port, got = await echo_server()
    phone = FakePhone(bridge.ws_url("/v1/exit/tunnel"), token, lambda h, p: ("127.0.0.1", port), judge,
                      sessions=sessions)
    task = asyncio.ensure_future(phone.run())
    await asyncio.wait_for(phone.ready.wait(), 10)
    await asyncio.wait_for(phone.welcomed.wait(), 10)
    try:
        return await steps(phone, got)
    finally:
        task.cancel()
        server.close()


async def carry(bridge, size=0):
    """One stream to HOST through the hub; the bytes echoed back."""
    line, reader, writer = await exit_stream(sock(bridge), HOST)
    assert line == "OK", line
    hello = client_hello(HOST)
    payload = os.urandom(size)
    writer.write(hello + payload)
    await writer.drain()
    back = await asyncio.wait_for(reader.readexactly(len(hello) + size), 30)
    writer.write_eof()
    await asyncio.wait_for(reader.read(), 10)
    writer.close()
    return back[len(hello):] == payload


def test_off_by_default(bridge):
    assert bridge.get("/v1/exit/tunnel", headers=AUTH).status_code == 404
    assert not (bridge.state_dir / "phone-exit").exists()
    assert bridge.get("/v1/exit/session", headers=AUTH).json()["enabled"] is False
    assert bridge.get("/v1/exit", headers=AUTH).json()["enabled"] is False
    assert bridge.post("/v1/exit/sessions", headers=AUTH, json={"agent": "wellness", "sites": [SITE]}).status_code == 404
    give_token(bridge)
    names = [t["name"] for t in rpc(bridge, "tools/list").json()["result"]["tools"]]
    assert "ask_phone_exit" not in names


def test_the_tunnel_needs_its_key_and_a_session(bridges):
    bridge = exit_bridge(bridges)
    for wrong in (None, "nope", BRIDGE_KEY[:-1]):
        with pytest.raises(InvalidStatus) as refused:
            open_ws(bridge.ws_url("/v1/exit/tunnel"), {"Authorization": f"Bearer {wrong}"} if wrong else {})
        assert refused.value.response.status_code == 401
    assert bridge.get("/v1/exit/session").status_code == 401   # the state and the kill switch: the bridge key

    async def no_session(token):
        phone = FakePhone(bridge.ws_url("/v1/exit/tunnel"), token, lambda h, p: ("127.0.0.1", 9),
                          sessions=["unknown-session"])
        await asyncio.wait_for(phone.run(), 10)
        return phone.welcomes, phone.bye

    for good in (TOKEN, BRIDGE_KEY):
        welcomes, bye = asyncio.run(no_session(good))
        assert welcomes == [{"v": 1, "sessions": [], "refused": [{"id": "unknown-session", "why": "unknown"}]}]
        assert bye == "no_session"


def test_a_phone_with_its_own_device_key_carries_the_site(bridges):
    """04/12 (1.2 pre-test, Alex's two places): every phone but the first of a place has a key of its own
    (device_keys.rs, approved from another device): the tunnel took the bridge key only, so those phones got a 401 —
    « Your server refused this phone's connection » on the iPhone, a relay stopped without a word on Android. The
    tunnel takes what every other route takes: a device's own key carries, a removed one is refused, a wrong one
    counts as a wrong key."""
    bridge = exit_bridge(bridges)
    made = bridge.post("/v1/device-keys", headers=AUTH, json={"name": "Pixel"})
    assert made.status_code == 200, made.text
    device_key, device_id = made.json()["key"], made.json()["id"]
    session = start_session(bridge)

    async def steps(phone, got):
        assert [s["id"] for s in phone.welcomes[0]["sessions"]] == [session["id"]]
        return await carry(bridge, 50_000)

    assert asyncio.run(with_phone(bridge, steps, [session["id"]], token=device_key))
    assert bridge.delete(f"/v1/device-keys/{device_id}", headers=AUTH).status_code == 200
    with pytest.raises(InvalidStatus) as refused:
        open_ws(bridge.ws_url("/v1/exit/tunnel"), {"Authorization": f"Bearer {device_key}"})
    assert refused.value.response.status_code == 401
    # A retired device is refused without counting a wrong key. Only an unknown key sets phone_refused.
    assert not bridge.logged("phone exit: tunnel refused (credentials)")
    with pytest.raises(InvalidStatus) as unknown:
        open_ws(bridge.ws_url("/v1/exit/tunnel"), {"Authorization": "Bearer nope"})
    assert unknown.value.response.status_code == 401
    assert bridge.logged("phone exit: tunnel refused (credentials)")
    # a session no phone carried right after a phone was refused: `phone_refused` (it tried), told in its own words —
    # never `not_started` (no phone came) nor « paused » (the agent blamed the person's Wi-Fi, 04/12)
    start_session(bridge, ["refused.example"])

    async def after_refusal():
        line, _, writer = await exit_stream(sock(bridge), "www.refused.example")
        writer.close()
        return line, await hub_line(sock(bridge), "WHY wellness www.refused.example")

    line, why = asyncio.run(after_refusal())
    assert line == "ERR phone_refused" and why.split()[0] == "phone_refused", (line, why)


def test_the_card_flow(bridges):
    """The agent asks; the card (« Oui » / « Non » only, 1.2); « once » makes the session the phone carries; an older
    app's « always » is a plain « Oui », no site kept for good; « Non » makes nothing; the tool says what happened and
    never lets the agent retry blindly."""
    bridge = exit_bridge(bridges, start_wait_seconds=5)
    names = [t["name"] for t in rpc(bridge, "tools/list").json()["result"]["tools"]]
    assert "ask_phone_exit" in names
    asked = call(bridge, "ask_phone_exit", {"site": f"https://www.{SITE}/espace?x=1", "reason": "Cloudflare"})
    assert not asked.get("isError") and "got a card" in text_of(asked), asked
    again = call(bridge, "ask_phone_exit", {"site": f"www.{SITE}"})
    assert "already has a card" in text_of(again)
    [card] = cards(bridge)
    assert card["agent"] == "wellness" and card["choices"] == ["once", "deny"]
    assert card["bip_exit"] == {"site": SITE, "host": f"www.{SITE}", "reason": "Cloudflare", "kind": "ask",
                                "wifi_only": False}
    assert SITE in card["description"]
    answer = bridge.post("/v1/approve", headers=AUTH, json={"agent": "wellness", "run_id": card["run_id"],
                                                             "choice": "once", "request_id": card["request_id"]})
    assert answer.status_code == 200, answer.text
    body = answer.json()
    session = body["exit"]["session"]
    assert body["choice"] == "once" and body["exit"]["tunnel"] == "/v1/exit/tunnel"
    assert session["agent"] == "wellness" and session["sites"] == [SITE] and session["state"] == "accepted"
    assert session["used_bytes"] == 0 and session["max_minutes"] == 120 and "cap_mb" not in session
    assert cards(bridge) == []
    # answered already
    assert bridge.post("/v1/approve", headers=AUTH, json={"agent": "wellness", "run_id": card["run_id"],
                                                           "choice": "once"}).status_code == 404
    # the tool now knows: a session covers the site (its phone not started yet: never a network trouble of theirs)
    told = text_of(call(bridge, "ask_phone_exit", {"site": SITE}))
    assert "has not started yet" in told and "Do NOT blame their Wi-Fi" in told, told
    # the decision is kept with the person's others
    log = (bridge.state_dir / "approvals" / "wellness.jsonl").read_text()
    assert card["run_id"] in log and '"once"' in log

    async def steps(phone, got):
        assert phone.welcomes[0]["sessions"][0]["id"] == session["id"]
        assert phone.welcomes[0]["sessions"][0]["state"] == "active"
        return await carry(bridge, 200_000)

    assert asyncio.run(with_phone(bridge, steps, [session["id"]]))
    # an older app's « Toujours » on another card (1.2, Alex 30/11: a plain « Oui »); « Non » on a third
    call(bridge, "ask_phone_exit", {"site": "other.example"})
    call(bridge, "ask_phone_exit", {"site": "third.example"})
    other, third = sorted(cards(bridge), key=lambda c: c["command"])
    ok = bridge.post("/v1/approve", headers=AUTH, json={"agent": "wellness", "run_id": other["run_id"],
                                                         "choice": "always"}).json()
    assert ok["choice"] == "once" and ok["exit"]["session"]["sites"] == ["other.example"]
    no = bridge.post("/v1/approve", headers=AUTH, json={"agent": "wellness", "run_id": third["run_id"],
                                                         "choice": "deny"}).json()
    assert no == {"ok": True, "choice": "deny"}
    overview = bridge.get("/v1/exit", headers=AUTH).json()
    assert overview["sites"] == [], "a site kept for good from a card"
    assert {s["sites"][0] for s in overview["sessions"]} == {SITE, "other.example"}
    # « Jamais »: no card, the agent told to hand over
    bridge.put("/v1/exit/sites/never.example", headers=AUTH, json={"mode": "never"})
    assert "never to use their phone" in text_of(call(bridge, "ask_phone_exit", {"site": "never.example"}))
    # « done » from the agent (an older tool list) never ends it (02/12: GLM said so after the first page, the iPhone
    # showed « Bip a fini » and the next page failed); « Arrêter » does
    assert "stops by itself" in text_of(call(bridge, "ask_phone_exit", {"site": SITE, "done": True}))
    assert session["id"] in [s["id"] for s in bridge.get("/v1/exit", headers=AUTH).json()["sessions"]]
    assert bridge.delete(f"/v1/exit/sessions/{session['id']}", headers=AUTH).json() == {"stopped": True}
    journal = bridge.get("/v1/exit/journal", headers=AUTH).json()["sessions"]
    assert journal[0]["id"] == session["id"] and journal[0]["ended"] == "user_stop"
    assert journal[0]["used_bytes"] >= 400_000 and journal[0]["hosts"][HOST] >= 400_000
    # never an address or a local name
    assert "not a site name" in text_of(call(bridge, "ask_phone_exit", {"site": "192.168.1.1"}))


def test_a_stream_crosses_the_phone_byte_for_byte(bridges):
    bridge = exit_bridge(bridges)
    session = start_session(bridge)
    payload = os.urandom(1_500_000)   # past the windows both ways

    async def steps(phone, got):
        line, reader, writer = await exit_stream(sock(bridge), HOST)
        assert line == "OK"
        state = httpx.get(f"{bridge.url}/v1/exit/session", headers=AUTH).json()
        assert state["connected"] and state["device"] == "fake" and state["streams"] == 1
        assert state["sessions"] == [session["id"]]
        assert phone.opens[0] == {"host": HOST, "port": 443, "agent": "wellness", "session": session["id"]}
        hello = client_hello(HOST)
        writer.write(hello + payload)
        await writer.drain()
        back = await asyncio.wait_for(reader.readexactly(len(hello) + len(payload)), 30)
        writer.write_eof()
        assert await asyncio.wait_for(reader.read(), 10) == b""
        writer.close()
        await asyncio.sleep(0.3)
        after = httpx.get(f"{bridge.url}/v1/exit/session", headers=AUTH).json()
        assert after["up"] >= 1_500_000 and after["down"] >= 1_500_000 and after["opened"] == 1, after
        assert after["streams"] == 0
        await asyncio.sleep(5.5)   # USAGE every 5 s, for the notification's MB
        return back, phone.usages

    back, usages = asyncio.run(with_phone(bridge, steps, [session["id"]]))
    assert back[-len(payload):] == payload and back.startswith(b"\x16\x03\x01")
    assert usages and usages[-1]["sessions"][0]["id"] == session["id"]
    assert usages[-1]["sessions"][0]["used_bytes"] >= 3_000_000
    line = [e for e in bridge.logged("phone exit stream") if e["ended"] != "closed_before_hello"][0]
    assert line["host"] == HOST and line["agent"] == "wellness" and line["session"] == session["id"]
    assert line["up"] >= 1_500_000 and line["down"] >= 1_500_000 and line["ended"] == "fin/fin"
    assert payload[:64].hex() not in bridge.log_path.read_text(errors="replace")


def test_refused_before_the_phone_is_asked(bridges):
    bridge = exit_bridge(bridges)
    session = start_session(bridge)

    async def steps(phone, got):
        out = {}
        for host, port, agent in [
                ("other.example", 443, "wellness"), ("10.0.0.1", 443, "wellness"), ("192.168.1.1", 443, "wellness"),
                ("[::1]", 443, "wellness"), ("64:ff9b::c0a8:101", 443, "wellness"),
                ("::ffff:192.168.1.1", 443, "wellness"), ("2130706433", 443, "wellness"),
                ("localhost", 443, "wellness"), ("nas.local", 443, "wellness"), (HOST, 80, "wellness"),
                (HOST, 443, "someone-else"), ("evil-phone.example", 443, "wellness")]:
            line, _, writer = await exit_stream(sock(bridge), host, port, agent)
            writer.close()
            out[f"{host}:{port}:{agent}"] = line
        return out, list(phone.opens)

    out, opens = asyncio.run(with_phone(bridge, steps, [session["id"]]))
    assert out == {
        "other.example:443:wellness": "ERR not_allowed", "10.0.0.1:443:wellness": "ERR literal_ip",
        "192.168.1.1:443:wellness": "ERR literal_ip", "[::1]:443:wellness": "ERR literal_ip",
        "64:ff9b::c0a8:101:443:wellness": "ERR literal_ip", "::ffff:192.168.1.1:443:wellness": "ERR literal_ip",
        "2130706433:443:wellness": "ERR literal_ip", "localhost:443:wellness": "ERR local_name",
        "nas.local:443:wellness": "ERR local_name", f"{HOST}:80:wellness": "ERR port",
        f"{HOST}:443:someone-else": "ERR not_allowed",   # not an agent of this place
        "evil-phone.example:443:wellness": "ERR not_allowed",
    }
    assert opens == []   # the phone was never asked
    reasons = {(e["host"], e["reason"]) for e in bridge.logged("phone exit refused")}
    assert ("10.0.0.1", "literal_ip") in reasons and ("other.example", "not_allowed") in reasons


def test_no_phone_never_the_datacenter_and_the_agent_told_why(bridges):
    """A session accepted but no phone relaying: refused `not_started` (after a short wait for a phone starting; 04/12:
    it was `paused`, read by the agent as « their phone lost its network »), the reason kept for the browser tool; a
    « Toujours » site with no session makes a card to restart the relay."""
    bridge = exit_bridge(bridges)
    start_session(bridge)
    bridge.put("/v1/exit/sites/always.example", headers=AUTH, json={"mode": "always"})

    async def steps():
        line, _, writer = await exit_stream(sock(bridge), HOST)
        writer.close()
        why = await hub_line(sock(bridge), f"WHY wellness www.{SITE}")
        none = await hub_line(sock(bridge), "WHY wellness www.elsewhere.example")
        always, _, w2 = await exit_stream(sock(bridge), "www.always.example")
        w2.close()
        return line, why, none, always

    line, why, none, always = asyncio.run(steps())
    assert line == "ERR not_started" and why.split()[0] == "not_started" and none == "NONE"
    assert always == "ERR paused"
    [card] = cards(bridge)
    assert card["bip_exit"]["kind"] == "restart" and card["choices"] == ["once", "deny"]
    assert card["bip_exit"]["site"] == "always.example"
    assert "Toujours" in card["description"] or "Always" in card["description"]
    reasons = [e["reason"] for e in bridge.logged("phone exit refused")]
    assert reasons[-2:] == ["not_started", "paused"], reasons


def test_yes_and_no_phone_came_asking_again_makes_a_card_that_starts_it(bridges):
    """27/12 (Alex's Android): « Oui », no phone came, and asking again only answered « it has not started yet »: nothing
    on the phone could start it again. A session no phone came to carry asks again; its « Oui » is a new session the
    phone carries at once, « Non » leaves nothing waiting."""
    bridge = exit_bridge(bridges)

    def answer(choice):
        [card] = cards(bridge)
        return bridge.post("/v1/approve", headers=AUTH, json={"agent": "wellness", "run_id": card["run_id"],
                                                               "choice": choice}).json()

    async def stream():
        line, _, writer = await exit_stream(sock(bridge), HOST)
        writer.close()
        return line, await hub_line(sock(bridge), f"STATE wellness {HOST}")

    call(bridge, "ask_phone_exit", {"site": SITE})
    first = answer("once")["exit"]["session"]
    assert asyncio.run(stream()) == ("ERR not_started", "NONE")
    assert "got a card" in text_of(call(bridge, "ask_phone_exit", {"site": SITE}))
    assert asyncio.run(hub_line(sock(bridge), f"STATE wellness {HOST}")) == "WAITING"
    assert "exit" not in answer("deny")
    call(bridge, "ask_phone_exit", {"site": SITE})
    second = answer("once")["exit"]["session"]
    assert second["id"] != first["id"] and second["state"] == "accepted"
    assert [s["id"] for s in bridge.get("/v1/exit/sessions", headers=AUTH).json()["sessions"]] == [second["id"]]

    async def steps(phone, got):
        # carried: live, no card any more however long ago the « Oui » was
        await asyncio.sleep(0.6)
        return await carry(bridge, 1000), await hub_line(sock(bridge), f"ASK wellness {HOST} DataDome")

    assert asyncio.run(with_phone(bridge, steps, [second["id"]])) == (True, "LIVE")
    time.sleep(1.5)   # the Boîte's look, every second: nothing said of the one replaced, as the new one works
    assert bridge.get("/v1/exit/journal", headers=AUTH).json()["sessions"][0]["ended"] == "replaced"
    assert not [i for i in boite_items(bridge) if "phone.example" in json.dumps(i)], boite_items(bridge)


def test_a_challenge_page_asks_the_person(bridges):
    """The browser tool's `ASK` (a challenge page): a card once, then « waiting »; « live » when a session covers it;
    « never » when the person said Jamais; never for an agent that is not the person's own."""
    bridge = exit_bridge(bridges)

    async def steps():
        first = await hub_line(sock(bridge), "ASK wellness www.blocked.example DataDome")
        second = await hub_line(sock(bridge), "ASK wellness www.blocked.example DataDome")
        stranger = await hub_line(sock(bridge), "ASK someone-else www.blocked.example DataDome")
        literal = await hub_line(sock(bridge), "ASK wellness 192.168.1.1 DataDome")
        return first, second, stranger, literal

    assert asyncio.run(steps()) == ("CARD", "WAITING", "NO not_own", "NO literal_ip")
    [card] = cards(bridge)
    assert card["bip_exit"]["reason"] == "DataDome" and card["bip_exit"]["site"] == "blocked.example"
    bridge.put("/v1/exit/sites/blocked.example", headers=AUTH, json={"mode": "never"})
    assert cards(bridge) == []   # « Jamais » withdraws its card
    start_session(bridge, ["live.example"])

    async def more():
        return (await hub_line(sock(bridge), "ASK wellness www.blocked.example DataDome"),
                await hub_line(sock(bridge), "ASK wellness www.live.example DataDome"))

    assert asyncio.run(more()) == ("NO never", "LIVE")


def test_the_browser_asks_where_the_phone_stands_without_ever_making_a_card(bridges):
    """antibot-guard review 2 (B3): while the browser waits for the person's hand on a bot check, it asks the hub where
    the phone stands (`STATE`), never `ASK` again: no new card nor notification after a « Refuser »; « LIVE » once a
    session covers the site."""
    bridge = exit_bridge(bridges)

    async def asked():
        return [await hub_line(sock(bridge), "STATE wellness www.blocked.example"),
                await hub_line(sock(bridge), "ASK wellness www.blocked.example reCAPTCHA"),
                await hub_line(sock(bridge), "STATE wellness www.blocked.example")]

    assert asyncio.run(asked()) == ["NONE", "CARD", "WAITING"]
    [card] = cards(bridge)
    no = bridge.post("/v1/approve", headers=AUTH, json={"agent": "wellness", "run_id": card["run_id"], "choice": "deny"})
    assert no.status_code == 200, no.text

    async def after():
        return [await hub_line(sock(bridge), "STATE wellness www.blocked.example") for _ in range(3)]

    assert asyncio.run(after()) == ["NONE"] * 3
    assert cards(bridge) == [], "never a card again"
    start_session(bridge, ["live.example"])
    assert asyncio.run(hub_line(sock(bridge), "STATE wellness www.live.example")) == "LIVE"


def test_the_phone_has_the_last_word_and_the_server_name_must_match(bridges):
    bridge = exit_bridge(bridges)
    session = start_session(bridge)

    def judge(host, port):
        return "private" if host.startswith("lan.") else None

    async def steps(phone, got):
        refused, _, w1 = await exit_stream(sock(bridge), f"lan.{SITE}")
        w1.close()
        why = await hub_line(sock(bridge), f"WHY wellness lan.{SITE}")
        # a tracker refused (`private`) is not a reason for the site's other pages
        assert await hub_line(sock(bridge), f"WHY wellness {HOST}") == "NONE"
        line, reader, writer = await exit_stream(sock(bridge), HOST)
        assert line == "OK"
        # a ClientHello naming another site on the same CDN: cut before anything reaches it
        writer.write(client_hello("bank.example") + b"secret request")
        await writer.drain()
        cut = await asyncio.wait_for(reader.read(), 10)
        writer.close()
        _, r3, w3 = await exit_stream(sock(bridge), HOST)
        w3.write(client_hello(None) + b"x")   # no server name at all
        await w3.drain()
        cut_none = await asyncio.wait_for(r3.read(), 10)
        w3.close()
        # Chrome's preconnect: opened, closed before its ClientHello: not a refusal
        pre, _, w4 = await exit_stream(sock(bridge), HOST)
        w4.close()
        await asyncio.sleep(0.5)
        return refused, why, cut, cut_none, pre, bytes(got), list(phone.refused)

    refused, why, cut, cut_none, pre, got, phone_refused = asyncio.run(with_phone(bridge, steps, [session["id"]], judge))
    assert refused == "ERR private" and why.split()[0] == "private" and (f"lan.{SITE}", "private") in phone_refused
    assert cut == b"" and cut_none == b"" and got == b"" and pre == "OK"
    reasons = [e["reason"] for e in bridge.logged("phone exit refused")]
    assert "phone:private" in reasons and "sni_mismatch" in reasons and "sni_missing" in reasons
    assert "not_tls" not in reasons   # the preconnect is not one
    assert [e for e in bridge.logged("phone exit stream") if e["ended"] == "closed_before_hello"]


def test_wifi_only_pause_and_the_phone_s_stop(bridges):
    bridge = exit_bridge(bridges)
    session = start_session(bridge)

    async def steps(phone, got):
        await phone.control(PAUSE, {"why": "wifi_only"})
        await asyncio.sleep(0.3)
        paused, _, w = await exit_stream(sock(bridge), HOST)
        w.close()
        state = httpx.get(f"{bridge.url}/v1/exit/sessions", headers=AUTH).json()["sessions"][0]["state"]
        await phone.control(RESUME, {})
        await asyncio.sleep(0.3)
        resumed = await carry(bridge, 1000)
        # « Arrêter » on the phone: END for its session, then the tunnel has nothing left
        await phone.control(END, {"id": session["id"], "why": "user_stop"})
        await asyncio.wait_for(phone.closed.wait(), 10)
        return paused, state, resumed, phone.bye

    paused, state, resumed, bye = asyncio.run(with_phone(bridge, steps, [session["id"]]))
    assert paused == "ERR wifi_only" and state == "paused" and resumed and bye == "no_session"
    [ended] = bridge.get("/v1/exit/journal", headers=AUTH).json()["sessions"]
    assert ended["ended"] == "user_stop" and ended["network"] == "wifi"


def test_limits_follow_the_session_across_reconnections(bridges):
    """The MB and the time go on when the phone reconnects (a network change); idle and time end the session, not
    the socket; a SESSIONS frame adds one while relaying."""
    bridge = exit_bridge(bridges)
    session = start_session(bridge)

    async def first(phone, got):
        return await carry(bridge, 300_000)

    assert asyncio.run(with_phone(bridge, first, [session["id"]]))

    async def again(phone, got):
        used = phone.welcomes[0]["sessions"][0]["used_bytes"]
        second = start_session(bridge, ["second.example"])
        await phone.control(SESSIONS, {"sessions": [session["id"], second["id"]]})
        await asyncio.sleep(0.3)
        return used, [s["id"] for s in phone.welcomes[-1]["sessions"]], second

    used, carried, second = asyncio.run(with_phone(bridge, again, [session["id"]]))
    assert used >= 600_000 and carried == [session["id"], second["id"]]
    # the phone gone: its sessions wait for it, not ended
    assert wait_for(lambda: {s["state"] for s in bridge.get("/v1/exit/sessions", headers=AUTH).json()["sessions"]}
                    == {"paused"})


def test_a_session_outlives_idleness_while_its_agent_works(bridges, fakes):
    """04/12 (Alex's Vinted job, background work): its browser restarted mid-job, nothing open through the phone for a
    while, the idle limit ended the session the person had said « Oui » to, and a new card was asked in the middle of
    the job. While the agent works (a turn the hub follows), idleness never ends it: the next page goes through the
    phone with no new card; the work over, the idle limit counts again."""
    bridge = exit_bridge(bridges, idle_minutes=0.05)   # 3 s
    fakes.hermes.rounds = 1000
    gate = threading.Event()
    fakes.hermes.runs["r1"] = [sse("run.started", run_id="r1"), gate, sse("run.completed", run_id="r1", output="Fait.")]
    assert app_turn(bridge, fakes, "Fais le tour des poussettes sur le site", "api_pe") == "r1"
    session = start_session(bridge)

    async def steps(phone, got):
        assert await carry(bridge, 1000)
        await asyncio.sleep(7)   # more than twice the idle limit, nothing open (its browser restarting)
        alive = not phone.closed.is_set() and phone.ends == []
        again = await carry(bridge, 1000)
        gate.set()   # the work ends: the idle limit counts from there
        await asyncio.wait_for(phone.closed.wait(), 30)
        return alive, again, phone.ends

    alive, again, ends = asyncio.run(with_phone(bridge, steps, [session["id"]]))
    assert alive, "the session ended while its agent was still at work"
    assert again and cards(bridge) == [], "a new card mid-job"
    assert ends == [{"id": session["id"], "why": "idle"}]


def test_idle_and_time_end_the_session(bridges):
    bridge = exit_bridge(bridges, idle_minutes=0.05)
    session = start_session(bridge)

    async def idle(phone, got):
        await asyncio.wait_for(phone.closed.wait(), 15)
        return phone.ends, phone.bye

    ends, bye = asyncio.run(with_phone(bridge, idle, [session["id"]]))
    assert ends == [{"id": session["id"], "why": "idle"}] and bye == "no_session"

    timed = exit_bridge(bridges, "timed", max_minutes=0.05)
    session = start_session(timed)

    async def expired(phone, got):
        while not phone.closed.is_set():
            try:
                await carry(timed, 1000)   # busy all along: the time limit still ends it
            except AssertionError:
                break   # refused: it ended between two pages
            await asyncio.sleep(0.2)
        await asyncio.wait_for(phone.closed.wait(), 10)
        return phone.ends

    assert asyncio.run(with_phone(timed, expired, [session["id"]]))[0]["why"] == "expired"

    async def after():
        line, _, w = await exit_stream(sock(timed), HOST)
        w.close()
        return line

    assert asyncio.run(after()) == "ERR expired"   # said, not « paused »


def test_the_idle_limit_holds_when_the_hub_socket_is_not_bound(bridges):
    # 10/12 battery: a basetemp too long for AF_UNIX (107 bytes) left the hub's socket unbound, and with it the
    # sessions' watch: test_idle_and_time_end_the_session waited 15 s for an idle end that never came.
    bridge = exit_bridge(bridges, "b" * 110, idle_minutes=0.05)
    assert len(sock(bridge).encode()) > 107
    session = start_session(bridge)

    async def idle(phone, got):
        await asyncio.wait_for(phone.closed.wait(), 15)
        return phone.ends

    assert asyncio.run(with_phone(bridge, idle, [session["id"]])) == [{"id": session["id"], "why": "idle"}]


def test_the_kill_switches_the_journal_and_the_boite(bridges):
    bridge = exit_bridge(bridges)
    one, two = start_session(bridge), start_session(bridge, ["second.example"])

    async def stopped(phone, got):
        await carry(bridge, 5000)
        stopped_one = httpx.delete(f"{bridge.url}/v1/exit/sessions/{two['id']}", headers=AUTH).json()
        await asyncio.sleep(0.3)
        answer = httpx.delete(f"{bridge.url}/v1/exit/session", headers=AUTH).json()
        await asyncio.wait_for(phone.closed.wait(), 10)
        return stopped_one, answer, phone.ends, phone.bye

    stopped_one, answer, ends, bye = asyncio.run(with_phone(bridge, stopped, [one["id"], two["id"]]))
    assert stopped_one == {"stopped": True} and answer["stopped"] is True
    assert ends == [{"id": two["id"], "why": "user_stop"}, {"id": one["id"], "why": "user_stop"}]
    assert bye in ("no_session", "user_stop")
    journal = bridge.get("/v1/exit/journal", headers=AUTH).json()["sessions"]
    assert [j["ended"] for j in journal] == ["user_stop", "user_stop"]
    # « Autoriser » off: every session ends `off`, streams refused `off`
    start_session(bridge)
    bridge.put("/v1/exit/settings", headers=AUTH, json={"allowed": False})
    assert bridge.get("/v1/exit/journal", headers=AUTH).json()["sessions"][0]["ended"] == "off"
    assert bridge.post("/v1/exit/sessions", headers=AUTH, json={"agent": "wellness", "sites": [SITE]}).status_code == 409
    settings = bridge.put("/v1/exit/settings", headers=AUTH, json={"allowed": True, "wifi_only": True}).json()["settings"]
    assert settings == {"allowed": True, "wifi_only": True, "minimal_route": True}
    assert bridge.put("/v1/exit/settings", headers=AUTH, json={"wifi_only": "yes"}).status_code == 422
    # one Boîte line per session (silent), in the agent's language. Waited for all three: `wait_for` returns at the
    # first non-empty answer, and the lines are stored one after the other (11/12, 1.2.1 public CI: read between the
    # second and the third, 3 ms apart, all three stored)
    def exit_lines():
        found = [i for i in boite_items(bridge) if "phone.example" in i["text"] or "second.example" in i["text"]]
        return found if len(found) >= 3 else []

    lines = wait_for(exit_lines, 10)
    assert len(lines) >= 3, boite_items(bridge)
    carried = [i for i in lines if " · " in i["text"] and "phone.example" in i["text"]][0]["text"]
    assert ("Mo" in carried or "MB" in carried) and "min" in carried


def test_browsers_set_up_before_learn_where_the_hub_is(bridges):
    """An agent's browser tool set up before the phone exit was switched on (its mcp.json) is told the hub's socket
    at the bridge's start, so it can tell the agent why a page failed."""
    bridge = bridges.new()
    config = bridge.state_dir / "browsers" / "wellness" / "mcp.json"
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text(json.dumps({"server": ["true"], "busy": "/nonexistent"}))
    bridge.config["phone_exit"] = {"enabled": True}
    bridge.start()
    written = wait_for(lambda: json.loads(config.read_text()).get("exit_sock"))
    assert written == sock(bridge)
    assert json.loads(config.read_text())["agent"] == "wellness"
    assert json.loads(config.read_text())["server"] == ["true"]   # the rest kept


def live_sessions(bridge, **query) -> list:
    return bridge.get("/v1/exit/sessions", headers=AUTH, params=query).json()["sessions"]


def test_a_pause_outlives_the_tunnel_until_the_phone_comes_back(bridges):
    """An iPhone put away says `PAUSE background`, then closes its tunnel (no BYE): its session stays `paused` with
    that reason (streams refused at once, never direct) until the phone comes back; « Seulement en Wi-Fi » on mobile
    data the same, refused `wifi_only`."""
    bridge = exit_bridge(bridges)
    away, wifi = start_session(bridge), start_session(bridge, ["second.example"])

    async def put_away(phone, got):
        await phone.control(PAUSE, {"why": "background"})
        await asyncio.sleep(0.3)
        await phone.ws.close()
        await asyncio.wait_for(phone.closed.wait(), 10)
        await asyncio.sleep(0.5)
        started = time.time()
        line, _, w = await exit_stream(sock(bridge), HOST)
        w.close()
        return line, time.time() - started

    line, took = asyncio.run(with_phone(bridge, put_away, [away["id"]]))
    [kept] = [s for s in live_sessions(bridge) if s["id"] == away["id"]]
    assert kept["state"] == "paused" and kept["paused_why"] == "background", kept
    assert line == "ERR paused" and took < 2.0

    async def mobile_data(phone, got):
        await phone.control(PAUSE, {"why": "wifi_only"})
        await asyncio.sleep(0.3)
        await phone.ws.close()
        await asyncio.wait_for(phone.closed.wait(), 10)
        await asyncio.sleep(0.5)
        line, _, w = await exit_stream(sock(bridge), "www.second.example")
        w.close()
        return line

    assert asyncio.run(with_phone(bridge, mobile_data, [wifi["id"]])) == "ERR wifi_only"
    assert [s for s in live_sessions(bridge) if s["id"] == wifi["id"]][0]["paused_why"] == "wifi_only"

    async def back(phone, got):
        state = [s for s in live_sessions(bridge) if s["id"] == away["id"]][0]
        return state, await carry(bridge, 1000)

    state, carried = asyncio.run(with_phone(bridge, back, [away["id"]]))
    assert state["state"] == "active" and state["paused_why"] is None and carried
    assert bridge.get("/v1/exit/journal", headers=AUTH).json()["sessions"] == []   # never ended


def test_a_paused_session_ends_at_the_idle_limit(bridges):
    bridge = exit_bridge(bridges, idle_minutes=0.05)
    session = start_session(bridge)

    async def put_away(phone, got):
        await phone.control(PAUSE, {"why": "background"})
        await phone.ws.close()
        await asyncio.wait_for(phone.closed.wait(), 10)

    asyncio.run(with_phone(bridge, put_away, [session["id"]]))
    ended = wait_for(lambda: bridge.get("/v1/exit/journal", headers=AUTH).json()["sessions"], 15)
    assert ended[0]["id"] == session["id"] and ended[0]["ended"] == "idle" and ended[0]["paused_why"] == "background"


def test_an_answered_card_s_session_is_listed_at_once(bridges):
    """The card answered through the common card path: its `accepted` session is in GET /v1/exit/sessions at once, so
    the phone that answered finds it (and never starts a second one)."""
    bridge = exit_bridge(bridges)
    call(bridge, "ask_phone_exit", {"site": f"https://www.{SITE}/espace", "reason": "Cloudflare"})
    [card] = cards(bridge)
    assert live_sessions(bridge) == []
    answer = bridge.post("/v1/approve", headers=AUTH, json={"agent": "wellness", "run_id": card["run_id"],
                                                             "choice": "once", "request_id": card["request_id"]})
    assert answer.status_code == 200, answer.text
    [listed] = live_sessions(bridge)
    assert listed["id"] == answer.json()["exit"]["session"]["id"] and listed["state"] == "accepted"
    assert listed["card"] == card["run_id"] and listed["sites"] == [SITE] and listed["agent"] == "wellness"
    # found by the phone's own words: the agent, the card's host or URL, the card
    assert [s["id"] for s in live_sessions(bridge, agent="wellness", site=f"www.{SITE}")] == [listed["id"]]
    assert [s["id"] for s in live_sessions(bridge, site=f"https://{HOST}/x?y=1")] == [listed["id"]]
    assert [s["id"] for s in live_sessions(bridge, card=card["run_id"])] == [listed["id"]]
    assert live_sessions(bridge, site="other.example") == [] and live_sessions(bridge, agent="nobody") == []
    # started from the app: no card on it
    assert start_session(bridge, ["other.example"]).get("card") is None


def test_welcome_only_narrows_the_phone_s_list(bridges):
    """WELCOME lists only the sessions the phone named, never another; the bridge opens streams only for the sessions
    the tunnel carries."""
    bridge = exit_bridge(bridges)
    mine, other = start_session(bridge), start_session(bridge, ["other.example"])

    async def steps(phone, got):
        first = phone.welcomes[0]
        refused, _, w = await exit_stream(sock(bridge), "www.other.example")
        w.close()
        await phone.control(SESSIONS, {"sessions": [mine["id"], "made-up"]})
        await asyncio.sleep(0.3)
        ok = await carry(bridge, 1000)
        return first, refused, phone.welcomes[-1], [o["host"] for o in phone.opens], ok

    first, refused, last, opened, ok = asyncio.run(with_phone(bridge, steps, [mine["id"]]))
    assert [s["id"] for s in first["sessions"]] == [mine["id"]] and first["refused"] == []
    assert refused == "ERR not_started" and ok   # the other session is not carried: never opened on this phone
    assert [s["id"] for s in last["sessions"]] == [mine["id"]]
    assert last["refused"] == [{"id": "made-up", "why": "unknown"}]
    assert opened == [HOST] and other["id"] not in str(first) + str(last)


def test_settings_and_sites(bridges):
    bridge = exit_bridge(bridges)
    over = bridge.get("/v1/exit", headers=AUTH).json()
    assert over["enabled"] is True and over["settings"] == {"allowed": True, "wifi_only": False, "minimal_route": True}
    assert "cap_choices" not in over
    put = bridge.put("/v1/exit/sites/www.Leboncoin.fr.", headers=AUTH,
                     json={"mode": "always", "minimal": False})
    assert put.status_code == 200, put.text
    assert put.json()["sites"][0]["site"] == "leboncoin.fr" and put.json()["sites"][0]["minimal"] is False
    assert bridge.put("/v1/exit/sites/10.0.0.1", headers=AUTH, json={"mode": "always"}).status_code == 422
    assert bridge.put("/v1/exit/sites/x.example", headers=AUTH, json={"mode": "maybe"}).status_code == 422
    assert bridge.delete("/v1/exit/sites/leboncoin.fr", headers=AUTH).json()["sites"] == []
    assert bridge.post("/v1/exit/sessions", headers=AUTH, json={"agent": "nobody", "sites": [SITE]}).status_code == 404
    stored = json.loads((bridge.state_dir / "phone-exit.json").read_text())
    assert oct((bridge.state_dir / "phone-exit.json").stat().st_mode & 0o777) == "0o600" and "sites" in stored


SENTENCE = "Je t'ai envoyé une carte pour passer par ton téléphone : réponds-y quand tu veux."


def test_a_card_still_waiting_stays_under_the_last_words_of_its_turn(bridges, fakes):
    """22/11 (Alex, Vie on aibox, « Oui, sous la phrase »): `ask_phone_exit` answers at once and the agent writes its
    sentence after the card. While the turn runs the apps draw the card at its end, under the words; once it is over the
    page the phones read places it (`after`) under the turn's last words, not between the call and the sentence where
    its time put it (it jumped up there when the turn ended)."""
    bridge = exit_bridge(bridges)
    hermes = fakes.hermes
    asked = "Passe par mon téléphone pour ameli"
    hermes.add_session("api_x", [{"role": "user", "content": asked, "timestamp": time.time() - 30}], title="Ameli")
    gate = threading.Event()
    hermes.runs["run_x"] = [sse("tool.started", run_id="run_x", tool="mcp_bipagents_ask_phone_exit", preview="x"), gate,
                            sse("run.completed", run_id="run_x", output=SENTENCE)]
    assert bridge.post("/v1/watch", headers=AUTH,
                       json={"agent": "wellness", "run_id": "run_x", "session_id": "api_x"}).status_code == 200
    assert wait_until(lambda: hermes.seen("/v1/runs/run_x/events"))
    time.sleep(0.3)
    answered = call(bridge, "ask_phone_exit", {"site": SITE, "reason": "Cloudflare"})
    assert not answered.get("isError") and "got a card" in text_of(answered), answered
    found = bridge.get("/v1/threads/resolve", headers=AUTH, params={"agent": "wellness", "session_id": "api_x"})
    assert found.status_code == 200, found.text
    thread = found.json()["thread"]["id"]

    def page():
        return bridge.get(f"/v1/threads/{thread}/timeline", headers=AUTH, params={"agent": "wellness"}).json()

    def waiting():
        return [a for a in page()["pending"]["approvals"] or [] if a["run_id"].startswith("bip-exit-")]

    assert wait_until(waiting, timeout=10), page()
    made = waiting()[0]["created_at"]
    # Hermes' rows of the turn as it keeps them: its first words and the call (before the card), the sentence after it
    hermes.add_session("api_x", [
        {"role": "user", "content": asked, "timestamp": made - 30},
        {"role": "assistant", "content": "ameli.fr me montre une page « Just a moment ».", "timestamp": made - 2,
         "tool_calls": [{"id": "x1", "function": {"name": "mcp_bipagents_ask_phone_exit", "arguments": "{}"}}]},
        {"role": "tool", "content": "Your person got a card.", "tool_call_id": "x1", "timestamp": made - 1},
        {"role": "assistant", "content": SENTENCE, "timestamp": made + 3},
    ], title="Ameli")
    gate.set()
    assert wait_until(lambda: page()["pending"]["run"] is None, timeout=15), page()
    seen = page()
    said = [(i["id"], i["kind"], i.get("text")) for i in seen["items"]]
    sentence = [i for i in seen["items"] if i.get("text") == SENTENCE]
    assert len(sentence) == 1, said
    [card] = waiting()
    assert card["after"] == sentence[0]["id"], (card["after"], said)


def test_two_cards_of_one_turn_come_in_the_order_they_were_asked(bridges, fakes):
    """22/11 relecture 2, R4: two cards waiting in one turn go after the same item (its last words), and both apps draw
    them in the page's order. That order is the one they were asked in, not Hermes' approvals first then the bridge's
    by kind: the phone exit's card asked first comes first, the command Hermes asks a second later after it."""
    bridge = exit_bridge(bridges)
    hermes = fakes.hermes
    hermes.add_session("api_y", [{"role": "user", "content": "Ameli, puis range le build", "timestamp": time.time() - 30}],
                       title="Deux cartes")
    gate, done = threading.Event(), threading.Event()
    hermes.runs["run_y"] = [sse("tool.started", run_id="run_y", tool="mcp_bipagents_ask_phone_exit", preview="x"), gate,
                            sse("approval.request", run_id="run_y", request_id="req-y", command="rm -rf build/",
                                choices=["once", "deny"]),
                            done, sse("run.completed", run_id="run_y", output="Fait.")]
    assert bridge.post("/v1/watch", headers=AUTH,
                       json={"agent": "wellness", "run_id": "run_y", "session_id": "api_y"}).status_code == 200
    assert wait_until(lambda: hermes.seen("/v1/runs/run_y/events"))
    time.sleep(0.3)
    answered = call(bridge, "ask_phone_exit", {"site": SITE, "reason": "Cloudflare"})
    assert not answered.get("isError"), answered
    found = bridge.get("/v1/threads/resolve", headers=AUTH, params={"agent": "wellness", "session_id": "api_y"})
    thread = found.json()["thread"]["id"]

    def approvals():
        page = bridge.get(f"/v1/threads/{thread}/timeline", headers=AUTH, params={"agent": "wellness"}).json()
        return page["pending"]["approvals"] or []

    assert wait_until(lambda: any(a["run_id"].startswith("bip-exit-") for a in approvals()), timeout=10), approvals()
    time.sleep(1.1)   # Hermes asks its command a second later
    gate.set()
    assert wait_until(lambda: len(approvals()) == 2, timeout=10), approvals()
    both = approvals()
    assert [a["run_id"][:9] for a in both] == ["bip-exit-", "run_y"], [(a["run_id"], a.get("created_at")) for a in both]
    assert both[0]["after"] == both[1]["after"], both
    done.set()



def phone_card_in_a_turn(bridges, fakes, session, run):
    """Vie (a managed install: the bridge resumes agents there, card_place.rs `watch`) asks for the person's phone in
    its turn `run` of `session` (ask_phone_exit), writes its sentence and its turn ends: the card waits, placed in that
    conversation."""
    from conftest import managed_install, profile, wait_registered
    from test_cards_resume import follow
    from test_sandbox import TOKENS, give_tokens
    bridge = bridges.new()
    bridge.config["agents"].pop("Wellness", None)
    hub = managed_install(bridge, fakes, agents=("vie",))
    (profile(hub, "vie") / "config.yaml").write_text("model:\n  provider: lmstudio\n")
    bridge.config["phone_exit"] = {"enabled": True, "token_sha256": hashlib.sha256(TOKEN.encode()).hexdigest()}
    bridge.start()
    wait_registered(bridge, ["vie"])
    give_tokens(bridge, ["vie"])
    fakes.hermes.add_session(session, [{"role": "user", "content": f"Cherche-moi une veste sur {SITE}"}], title="Veste")
    gate = threading.Event()
    follow(bridge, fakes, run, session, "vie", [sse("tool.started", run_id=run, tool="mcp_bipagents_ask_phone_exit",
                                                    preview="x"), gate, sse("run.completed", run_id=run, output=SENTENCE)])
    asked = call(bridge, "ask_phone_exit", {"site": f"https://www.{SITE}/catalog", "reason": "Access denied"},
                 token=TOKENS["vie"], session=session)
    assert not asked.get("isError") and "got a card" in text_of(asked), asked
    [card] = wait_for(lambda: cards(bridge))
    gate.set()
    time.sleep(2)   # its turn over
    return bridge, card


def approve(bridge, card, choice):
    return bridge.post("/v1/approve", headers=AUTH, json={"agent": "vie", "run_id": card["run_id"],
                                                         "request_id": card["request_id"], "choice": choice})


def test_yes_to_the_phone_card_resumes_the_agent_once_in_its_conversation(bridges, fakes):
    """01/12 (Alex, Bip on Vinted, Android): « Oui » on the card, and Bip waited until Alex wrote « vas-y ». The answer
    resumes the agent once, in the conversation that asked, told (model side) that their phone now carries the site."""
    from test_cards_resume import once
    bridge, card = phone_card_in_a_turn(bridges, fakes, "api_vinted", "run_vinted")
    answered = approve(bridge, card, "once")
    assert answered.status_code == 200 and answered.json()["exit"]["session"]["sites"] == [SITE], answered.text
    told = once(fakes, "api_vinted")
    assert "ALLOWED" in told and f"open {SITE} again now" in told, told


def test_the_phone_back_by_itself_takes_its_useless_card_away_and_the_agent_goes_on(bridges, fakes):
    """27/12 (review): a phone lost a while, a card made to start it again, the phone back by itself: the card stayed.
    It goes, no answer is written for the person, and the agent that waited for it goes on, once."""
    from test_cards_resume import once
    bridge, card = phone_card_in_a_turn(bridges, fakes, "api_back", "run_back")
    session = start_session(bridge, agent="vie")

    async def steps(phone, got):
        return await asyncio.to_thread(wait_for, lambda: not cards(bridge)), await asyncio.to_thread(once, fakes, "api_back")

    gone, told = asyncio.run(with_phone(bridge, steps, [session["id"]]))
    assert gone and f"open {SITE} again now" in told, told
    kept = bridge.state_dir / "approvals" / "vie.jsonl"
    assert not kept.exists() or card["run_id"] not in kept.read_text()


def test_no_to_the_phone_card_resumes_the_agent_once_to_say_it_cannot(bridges, fakes):
    from test_cards_resume import once
    bridge, card = phone_card_in_a_turn(bridges, fakes, "api_vinted_no", "run_vinted_no")
    answered = approve(bridge, card, "deny")
    assert answered.status_code == 200 and answered.json()["choice"] == "deny", answered.text
    told = once(fakes, "api_vinted_no")
    assert "REFUSED" in told and SITE in told and "without their phone" in told, told


def test_yes_seen_by_the_browser_waiting_on_the_block_page_starts_no_other_turn(bridges, fakes):
    """The card the browser asked itself (a block page: `ASK`) while its call waits for the person: their « Oui »
    reaches the turn through that call (`STATE` says LIVE: « reload the page and go on »), so no turn is resumed for it
    after that turn ends."""
    from conftest import managed_install, profile, wait_registered
    from test_cards_resume import follow, none_for_a_while
    bridge = bridges.new()
    bridge.config["agents"].pop("Wellness", None)
    hub = managed_install(bridge, fakes, agents=("vie",))
    (profile(hub, "vie") / "config.yaml").write_text("model:\n  provider: lmstudio\n")
    bridge.config["phone_exit"] = {"enabled": True, "token_sha256": hashlib.sha256(TOKEN.encode()).hexdigest()}
    bridge.start()
    wait_registered(bridge, ["vie"])
    fakes.hermes.add_session("api_block", [{"role": "user", "content": f"Va sur {SITE}"}], title="Bloqué")
    gate = threading.Event()
    follow(bridge, fakes, "run_block", "api_block", "vie", [
        sse("tool.started", run_id="run_block", tool="mcp_stealth_navigate", preview="x"), gate,
        sse("tool.completed", run_id="run_block", tool="mcp_stealth_navigate"),
        sse("tool.started", run_id="run_block", tool="mcp_stealth_reload_page", preview="x"),
        sse("tool.completed", run_id="run_block", tool="mcp_stealth_reload_page"),
        sse("run.completed", run_id="run_block", output="C'est bon, je reprends la recherche.")])
    assert asyncio.run(hub_line(sock(bridge), f"ASK vie www.{SITE} Cloudflare challenge")) == "CARD"
    [card] = wait_for(lambda: cards(bridge))
    assert approve(bridge, card, "once").status_code == 200
    assert asyncio.run(hub_line(sock(bridge), f"STATE vie www.{SITE}")) == "LIVE"
    gate.set()   # the call returns « reload the page and go on », and the turn does (reload_page)
    none_for_a_while(fakes, "api_block")


def test_yes_seen_by_the_waiting_browser_whose_answer_never_reached_the_turn_still_resumes_it(bridges, fakes):
    """01/12 evening (Alex, pretest 4089a69): the browser's call waited on the page, « Oui » about a minute later, the
    hub said LIVE to it, but its answer never reached the turn (it ended meanwhile: Hermes gave up on the call), and the
    card counted as told: Bip waited until « alors ? ». Told only by a call of the turn after the answer."""
    from conftest import managed_install, profile, wait_registered
    from test_cards_resume import follow, once
    bridge = bridges.new()
    bridge.config["agents"].pop("Wellness", None)
    hub = managed_install(bridge, fakes, agents=("vie",))
    (profile(hub, "vie") / "config.yaml").write_text("model:\n  provider: lmstudio\n")
    bridge.config["phone_exit"] = {"enabled": True, "token_sha256": hashlib.sha256(TOKEN.encode()).hexdigest()}
    bridge.start()
    wait_registered(bridge, ["vie"])
    fakes.hermes.add_session("api_lost", [{"role": "user", "content": "Tu peux me chercher ça sur Vinted ?"}],
                             title="Vinted")
    gate = threading.Event()
    follow(bridge, fakes, "run_lost", "api_lost", "vie", [
        sse("tool.started", run_id="run_lost", tool="mcp_stealth_navigate", preview="x"), gate,
        sse("run.failed", run_id="run_lost", error="tool call timed out")])
    assert asyncio.run(hub_line(sock(bridge), f"ASK vie www.{SITE} Cloudflare challenge")) == "CARD"
    [card] = wait_for(lambda: cards(bridge))
    time.sleep(5)
    assert approve(bridge, card, "once").status_code == 200
    assert asyncio.run(hub_line(sock(bridge), f"STATE vie www.{SITE}")) == "LIVE"
    gate.set()
    told = once(fakes, "api_lost")
    assert "ALLOWED" in told and f"open {SITE} again now" in told, told


def test_the_tool_is_listed_only_while_the_person_allows_it(bridges):
    """The review's minor 3 (01/12): « Autoriser » off in the app, the agent isn't shown ask_phone_exit (≈ 300 tokens a
    call for nothing); on again, it is. A call from a list taken before is told it is off."""
    bridge = exit_bridge(bridges)

    def listed():
        return "ask_phone_exit" in [t["name"] for t in rpc(bridge, "tools/list").json()["result"]["tools"]]

    assert listed()
    assert bridge.put("/v1/exit/settings", headers=AUTH, json={"allowed": False}).status_code == 200
    assert not listed()
    assert "switched off" in text_of(call(bridge, "ask_phone_exit", {"site": SITE}))
    assert bridge.put("/v1/exit/settings", headers=AUTH, json={"allowed": True}).status_code == 200
    assert listed()


def ban_card_in_a_turn(bridges, fakes, session, run, other_turn=False):
    """Alex's real test (01/12 evening, pretest 4089a69, Android): « Tu peux me chercher ça sur Vinted ? », Vinted's
    1005 page, the card asked by the browser itself (a ban: no wait, 0fa40d91c), its call returned and the turn ended.
    `other_turn`: another turn of the same agent goes on meanwhile (a routine, a task, another conversation)."""
    from conftest import managed_install, profile, wait_registered
    from test_cards_resume import follow
    bridge = bridges.new()
    bridge.config["agents"].pop("Wellness", None)
    hub = managed_install(bridge, fakes, agents=("vie",))
    (profile(hub, "vie") / "config.yaml").write_text("model:\n  provider: lmstudio\n")
    bridge.config["phone_exit"] = {"enabled": True, "token_sha256": hashlib.sha256(TOKEN.encode()).hexdigest()}
    bridge.start()
    wait_registered(bridge, ["vie"])
    other = threading.Event()
    if other_turn:
        fakes.hermes.add_session("api_other", [{"role": "user", "content": "Range mes mails"}], title="Mails")
        follow(bridge, fakes, "run_other", "api_other", "vie", [
            sse("tool.started", run_id="run_other", tool="mcp_bipagents_mail_search", preview="x"), other,
            sse("run.completed", run_id="run_other", output="Rangé.")])
    fakes.hermes.add_session(session, [{"role": "user", "content": "Tu peux me chercher ça sur Vinted ?"}], title="Vinted")
    gate = threading.Event()
    follow(bridge, fakes, run, session, "vie", [
        sse("tool.started", run_id=run, tool="mcp_stealth_navigate", preview="x"), gate,
        sse("tool.completed", run_id=run, tool="mcp_stealth_navigate"),
        sse("run.completed", run_id=run, output="Vinted refuse les serveurs : je t'ai envoyé une carte pour passer par "
                                                "ton téléphone.")])
    assert asyncio.run(hub_line(sock(bridge), f"ASK vie www.{SITE} Cloudflare challenge")) == "CARD"
    [card] = wait_for(lambda: cards(bridge))
    gate.set()
    return bridge, card, other


@pytest.mark.parametrize("other_turn", [False, True])
def test_yes_a_minute_after_the_browsers_card_on_a_ban_resumes_the_agent_once(bridges, fakes, other_turn):
    """« Oui » about a minute after the card (Alex, 01/12 evening: Bip waited until « alors ? » four minutes later): the
    answer resumes the agent once, in the conversation that met the ban, told to open the site again."""
    from test_cards_resume import once
    bridge, card, other = ban_card_in_a_turn(bridges, fakes, "api_ban", "run_ban", other_turn)
    time.sleep(15)   # the turn long over when the person answers
    assert approve(bridge, card, "once").status_code == 200
    told = once(fakes, "api_ban")
    assert "ALLOWED" in told and f"open {SITE} again now" in told, told
    other.set()


def test_yes_while_the_ban_turn_browses_elsewhere_still_resumes_once(bridges, fakes):
    """The review of 6e86d5aed (02/12, test_review_yes_while_the_ban_turn_browses_elsewhere_still_resumes_once): the
    ban's card (no wait), the turn goes on and opens another page (another shop) after the person's « Oui », which it
    never learnt: one resumed turn still expected. A page counts as told only after the hub said LIVE to a browser call
    waiting for that card."""
    from conftest import managed_install, profile, wait_registered
    from test_cards_resume import follow, once
    bridge = bridges.new()
    bridge.config["agents"].pop("Wellness", None)
    hub = managed_install(bridge, fakes, agents=("vie",))
    (profile(hub, "vie") / "config.yaml").write_text("model:\n  provider: lmstudio\n")
    bridge.config["phone_exit"] = {"enabled": True, "token_sha256": hashlib.sha256(TOKEN.encode()).hexdigest()}
    bridge.start()
    wait_registered(bridge, ["vie"])
    fakes.hermes.add_session("api_else", [{"role": "user", "content": "Trouve-moi une veste"}], title="Veste")
    first, second = threading.Event(), threading.Event()
    follow(bridge, fakes, "run_else", "api_else", "vie", [
        sse("tool.started", run_id="run_else", tool="mcp_stealth_navigate", preview="x"), first,
        sse("tool.completed", run_id="run_else", tool="mcp_stealth_navigate"), second,
        sse("tool.started", run_id="run_else", tool="mcp_stealth_navigate", preview="leboncoin"),
        sse("tool.completed", run_id="run_else", tool="mcp_stealth_navigate"),
        sse("run.completed", run_id="run_else", output="Vinted refuse les serveurs ; voici sur leboncoin.")])
    assert asyncio.run(hub_line(sock(bridge), f"ASK vie www.{SITE} Cloudflare challenge")) == "CARD"
    [card] = wait_for(lambda: cards(bridge))
    first.set()
    time.sleep(1)
    assert approve(bridge, card, "once").status_code == 200
    time.sleep(1)
    second.set()
    told = once(fakes, "api_else")
    assert "ALLOWED" in told and f"open {SITE} again now" in told, told



def test_the_session_a_yes_made_lives_on_whatever_the_agent_says(bridges):
    """02/12 (Alex, iPhone, Vinted): the ban's card (no wait), « Oui »; in the resumed turn the agent opened the first
    page and said `done: true` at once (GLM-5.3 Flash does), the session ended « task_done », the iPhone showed « Bip a
    fini » on its relay screen and the next page failed (ERR_TUNNEL_CONNECTION_FAILED). An accepted session ends only on
    its limits (idle, time), « Arrêter » or a refusal: the phone still carries the site after the agent's « done »."""
    bridge = exit_bridge(bridges)
    assert asyncio.run(hub_line(sock(bridge), f"ASK wellness www.{SITE} Cloudflare challenge")) == "CARD"
    [card] = cards(bridge)
    yes = bridge.post("/v1/approve", headers=AUTH, json={"agent": "wellness", "run_id": card["run_id"],
                                                          "request_id": card["request_id"], "choice": "once"})
    assert yes.status_code == 200, yes.text
    session = yes.json()["exit"]["session"]
    said = text_of(call(bridge, "ask_phone_exit", {"site": SITE, "done": True}))
    assert "stops by itself" in said, said

    async def steps(phone, got):
        return await carry(bridge, 2000), await carry(bridge, 2000)

    assert asyncio.run(with_phone(bridge, steps, [session["id"]])) == (True, True)
    live = [s for s in bridge.get("/v1/exit", headers=AUTH).json()["sessions"] if s["id"] == session["id"]]
    assert live and live[0]["state"] in ("active", "paused", "accepted"), live


# --- 04/12 (Alex's Vinted job, background work; the review of c6dd00d31) ------------------------------------------------

def test_a_removed_devices_tunnel_is_closed_at_once(bridges):
    """Review of c6dd00d31: a tunnel opened with a device's own key stayed open after that device was removed, until it
    dropped by itself. Closed at once (`unauthorized`: « Ton téléphone n'a pas été accepté » on the iPhone), its session
    waiting `paused` for a phone with a valid key; another device removed leaves it alone."""
    bridge = exit_bridge(bridges)
    mine = bridge.post("/v1/device-keys", headers=AUTH, json={"name": "Pixel"}).json()
    other = bridge.post("/v1/device-keys", headers=AUTH, json={"name": "iPad"}).json()
    session = start_session(bridge)

    async def steps(phone, got):
        assert await carry(bridge, 1000)
        assert bridge.delete(f"/v1/device-keys/{other['id']}", headers=AUTH).status_code == 200
        await asyncio.sleep(1)
        alive = not phone.closed.is_set()
        assert bridge.delete(f"/v1/device-keys/{mine['id']}", headers=AUTH).status_code == 200
        await asyncio.wait_for(phone.closed.wait(), 10)
        return alive, phone.bye

    alive, bye = asyncio.run(with_phone(bridge, steps, [session["id"]], token=mine["key"]))
    assert alive, "another device's removal closed this phone's tunnel"
    assert bye == "unauthorized"
    assert wait_for(lambda: [s["state"] for s in bridge.get("/v1/exit/sessions", headers=AUTH).json()["sessions"]]
                    == ["paused"])
    assert bridge.logged("phone exit: tunnel closed (its key is gone)")


def test_a_reopen_closes_every_phones_tunnel(bridges, fakes):
    """A device removed from the account, or an account recovered (the guichet's order, cloud_setup.rs `reopen`): every
    key changes, so every phone's open tunnel goes too (the bridge key's included); each comes back with its new key."""
    from test_cloud_setup import CLAIM_CONTEXT, b64, claim_body, cloud_bridge
    bridge, cloud = cloud_bridge(bridges, fakes, start=False)
    bridge.config["phone_exit"] = {"enabled": True, "token_sha256": hashlib.sha256(TOKEN.encode()).hexdigest(),
                                   "start_wait_seconds": 0.5}
    bridge.start()
    session = start_session(bridge)
    assert CLAIM_CONTEXT

    async def steps(phone, got):
        assert await carry(bridge, 1000)
        secret = bytes(range(32, 64))
        cloud.setup_file.write_text(json.dumps({"pair": b64(secret), "reopen": True}))
        cloud.done()
        request = json.dumps({"reopen": {"name": "Nouvel iPhone"}})
        again = bridge.post("/v1/setup/claim", json=claim_body(cloud.challenge(), request, secret=secret))
        assert again.status_code == 200 and again.json()["reopened"], again.text
        await asyncio.wait_for(phone.closed.wait(), 10)
        return phone.bye

    assert asyncio.run(with_phone(bridge, steps, [session["id"]], token=BRIDGE_KEY)) == "unauthorized"


def test_a_tunnel_probed_without_a_key_never_says_the_phone_was_refused(bridges):
    """Review of c6dd00d31: a request with no key at all (a robot knocking on /v1/exit/tunnel) made the agent say « your
    phone was not accepted ». Only a key that was presented and refused does; with none, no phone came: `not_started`."""
    bridge = exit_bridge(bridges)
    start_session(bridge)
    with pytest.raises(InvalidStatus) as refused:
        open_ws(bridge.ws_url("/v1/exit/tunnel"), {})
    assert refused.value.response.status_code == 401

    async def stream():
        line, _, writer = await exit_stream(sock(bridge), HOST)
        writer.close()
        return line

    assert asyncio.run(stream()) == "ERR not_started"
    with pytest.raises(InvalidStatus):
        open_ws(bridge.ws_url("/v1/exit/tunnel"), {"Authorization": "Bearer nope"})
    assert asyncio.run(stream()) == "ERR phone_refused"


def test_a_sub_agents_card_goes_to_the_conversation_it_works_for(bridges, fakes):
    """Hermes' sub-agent (`delegate_task`) calls with a session of its own (patch 0028), which no run the hub follows
    has: its card fell into the agent's main conversation. Now in the conversation of the turn it was delegated from
    (its parent in Hermes' store), the tool's card and the browser's (`ASK … @<session>`) alike."""
    bridge = exit_bridge(bridges)
    hermes = fakes.hermes
    hermes.add_session("api_parent", [{"role": "user", "content": "Cherche une poussette sur Vinted"}], title="Poussette")
    hermes.add_session("api_child", [], title="sub", parent_session_id="api_parent",
                       model_config=json.dumps({"_delegate_from": "api_parent"}))
    gate = threading.Event()
    hermes.runs["run_p"] = [sse("tool.started", run_id="run_p", tool="delegate_task", preview="x"), gate,
                            sse("run.completed", run_id="run_p", output="Fait.")]
    assert bridge.post("/v1/watch", headers=AUTH,
                       json={"agent": "wellness", "run_id": "run_p", "session_id": "api_parent"}).status_code == 200
    assert wait_until(lambda: hermes.seen("/v1/runs/run_p/events"))
    time.sleep(0.3)
    asked = call(bridge, "ask_phone_exit", {"site": SITE, "reason": "Access denied"}, session="api_child")
    assert "got a card" in text_of(asked), asked
    assert asyncio.run(hub_line(sock(bridge), "ASK wellness www.other.example @api_child DataDome")) == "CARD"
    parent = bridge.get("/v1/threads/resolve", headers=AUTH, params={"agent": "wellness", "session_id": "api_parent"})
    thread = parent.json()["thread"]["id"]

    def waiting():
        page = bridge.get(f"/v1/threads/{thread}/timeline", headers=AUTH, params={"agent": "wellness"}).json()
        return sorted(a["command"] for a in page["pending"]["approvals"] or [] if a["run_id"].startswith("bip-exit-"))

    assert wait_until(lambda: waiting() == ["other.example", SITE], timeout=10), waiting()
    places = json.loads((bridge.state_dir / "card-places.json").read_text())
    exits = {k: v for k, v in places.items() if k.startswith("bip-exit-")}
    assert len(exits) == 2 and all(p["session"] == "api_parent" and p["run"] == "run_p" for p in exits.values()), exits
    gate.set()


def vie_install(bridges, fakes, **exit_settings):
    """Vie on a managed install (the bridge resumes agents there: card_place.rs `watch`), its phone exit on."""
    from conftest import managed_install, profile, wait_registered
    from test_sandbox import give_tokens
    bridge = bridges.new()
    bridge.config["agents"].pop("Wellness", None)
    hub = managed_install(bridge, fakes, agents=("vie",))
    (profile(hub, "vie") / "config.yaml").write_text("model:\n  provider: lmstudio\n")
    bridge.config["phone_exit"] = {"enabled": True, "token_sha256": hashlib.sha256(TOKEN.encode()).hexdigest(),
                                   **exit_settings}
    bridge.start()
    wait_registered(bridge, ["vie"])
    give_tokens(bridge, ["vie"])
    return bridge


def task_from(bridge, fakes, asked_in):
    """Vie's turn in `asked_in` starts a background task (start_task); the task's run goes on until its gate. Returns
    (the task, its gate)."""
    from test_cards_resume import follow
    from test_sandbox import TOKENS
    fakes.hermes.rounds = 1000   # the task's run ends with its events, not with Hermes' status
    fakes.hermes.add_session(asked_in, [{"role": "user", "content": f"Fais le tour des poussettes sur {SITE}"}],
                             title="Poussettes")
    asking = threading.Event()
    follow(bridge, fakes, "run_ask", asked_in, "vie", [
        sse("tool.started", run_id="run_ask", tool="mcp_bipagents_start_task", preview="x"), asking,
        sse("run.completed", run_id="run_ask", output="Je lance le tour en arrière-plan.")])
    gate = threading.Event()
    fakes.hermes.runs["r1"] = [sse("tool.started", run_id="r1", tool="mcp_bipagents_ask_phone_exit", preview="x"),
                               gate, sse("run.completed", run_id="r1", output="Tour des poussettes : 12 annonces.")]
    started = call(bridge, "start_task", {"title": "Tour des poussettes", "instructions": f"Fais le tour sur {SITE}."},
                   token=TOKENS["vie"], session=asked_in)
    assert not started["isError"], text_of(started)
    asking.set()
    [job] = tasks(bridge)
    assert job["from_session"] == asked_in, job
    assert wait_until(lambda: fakes.hermes.seen("/p/vie/v1/runs/r1/events"), timeout=20)
    time.sleep(0.5)
    return job, gate


@pytest.mark.slow
def test_a_tasks_card_shows_where_it_was_asked_and_its_call_waits_for_the_yes(bridges, fakes):
    """04/12 (Alex's Vinted job, background work): the card about the phone a task asked was answered too late — the
    task's call never waited, and nobody is in the task's conversation —, so the task gave up « carte pas validée à
    temps ». Its card shows where the task was asked (with its push), and the call waits for the person's answer: their
    « Oui » goes straight on in the task, with no other turn after it."""
    from test_cards_resume import none_for_a_while
    from test_sandbox import TOKENS
    bridge = vie_install(bridges, fakes)
    job, gate = task_from(bridge, fakes, "api_ask")
    thread = bridge.get("/v1/threads/resolve", headers=AUTH, params={"agent": "vie", "session_id": "api_ask"})
    thread = thread.json()["thread"]["id"]
    answered = {}

    def person():
        def shown():
            page = bridge.get(f"/v1/threads/{thread}/timeline", headers=AUTH, params={"agent": "vie"}).json()
            return [a for a in page["pending"]["approvals"] or [] if a["run_id"].startswith("bip-exit-")]
        found = wait_until(shown, timeout=15)
        answered["shown"] = bool(found)
        time.sleep(2)
        card = cards(bridge)[0]
        answered["yes"] = bridge.post("/v1/approve", headers=AUTH, json={
            "agent": "vie", "run_id": card["run_id"], "request_id": card["request_id"], "choice": "once"}).status_code

    helper = threading.Thread(target=person)
    helper.start()
    started = time.time()
    said = call(bridge, "ask_phone_exit", {"site": f"https://www.{SITE}/catalog", "reason": "Access denied"},
                token=TOKENS["vie"], session=job["session_id"])
    helper.join(20)
    assert not helper.is_alive(), "the person's helper thread never ended"
    assert answered == {"shown": True, "yes": 200}, answered
    assert time.time() - started >= 2, "the call did not wait for the answer"
    assert "said yes" in text_of(said) and f"Open {SITE} again now" in text_of(said), said
    gate.set()
    fakes.hermes.rounds = 3   # the task's run, and the turn telling its end, over as Hermes says
    none_for_a_while(fakes, job["session_id"])
    none_for_a_while(fakes, "api_ask")


@pytest.mark.slow
def test_a_late_yes_to_a_tasks_card_goes_on_where_the_task_was_asked(bridges, fakes):
    """The same card unanswered within the call's wait: the task is told it stays (never « give up »); its run then
    ends. The person's « Oui » later brings the agent back where the task was asked — where they are —, never in the
    task's own conversation nobody sees: « start it again »."""
    from test_cards_resume import once
    from test_sandbox import TOKENS
    bridge = vie_install(bridges, fakes, task_wait_seconds=1)
    job, gate = task_from(bridge, fakes, "api_ask2")
    said = text_of(call(bridge, "ask_phone_exit", {"site": SITE, "reason": "Access denied"},
                        token=TOKENS["vie"], session=job["session_id"]))
    assert "hasn't answered" in said and "brings you back" in said, said
    gate.set()
    fakes.hermes.rounds = 3   # the task's run, and the turn telling its end, over as Hermes says
    assert wait_until(lambda: tasks(bridge)[0]["state"] == "done", timeout=30), tasks(bridge)
    [card] = cards(bridge)
    assert bridge.post("/v1/approve", headers=AUTH, json={"agent": "vie", "run_id": card["run_id"],
                                                          "request_id": card["request_id"], "choice": "once"}).status_code == 200
    told = once(fakes, "api_ask2")
    assert "ALLOWED" in told and f"open {SITE} again now" in told and "start_task" in told, told


def test_after_an_idle_end_the_site_is_asked_again_never_paused_with_no_card(bridges):
    """The lab of 04/12 (Alex's « carte de réactivation pas validée à temps »): a session over `idle` answered its sites
    `paused` for ten minutes — « their phone stopped opening it… restart it from the card or the notification » — with
    no card anywhere, and a « Toujours » site got its restart card only after those ten minutes. Now at once: a
    « Toujours » site asks its restart card, any other is asked again (`not_allowed`: ask_phone_exit). A session the
    person stopped still answers `paused` (no new card behind their « Arrêter »)."""
    bridge = exit_bridge(bridges, idle_minutes=0.05)
    bridge.put("/v1/exit/sites/always.example", headers=AUTH, json={"mode": "always"})
    idle = start_session(bridge, ["always.example", SITE])
    stopped = start_session(bridge, ["stopped.example"])
    assert bridge.delete(f"/v1/exit/sessions/{stopped['id']}", headers=AUTH).status_code == 200
    assert wait_for(lambda: idle["id"] in [j["id"] for j in bridge.get("/v1/exit/journal", headers=AUTH).json()["sessions"]
                                           if j["ended"] == "idle"], timeout=15)

    async def streams():
        lines = []
        for host in ("www.always.example", HOST, "www.stopped.example"):
            line, _, writer = await exit_stream(sock(bridge), host)
            writer.close()
            lines.append(line)
        return lines

    assert asyncio.run(streams()) == ["ERR paused", "ERR not_allowed", "ERR paused"]
    [card] = cards(bridge)
    assert card["bip_exit"]["site"] == "always.example" and card["bip_exit"]["kind"] == "restart", card


@pytest.mark.slow
def test_a_yes_after_the_person_stopped_the_task_never_starts_it_again(bridges, fakes):
    """Review of 476126456 (B1): the person stops the conversation (« le stop arrête l'agent et tout ce qu'il a lancé »,
    jobs.rs `stop_launched`) while the task's phone card still waits (2 h). Their later « Oui » to that card brings
    nothing back — no turn telling the agent to start that task again, neither where it was asked nor in the task's
    own conversation (card_place.rs `resume`, as tool_asks.rs `hold_back`)."""
    from test_cards_resume import QUIET, resumed
    from test_sandbox import TOKENS
    bridge = vie_install(bridges, fakes, task_wait_seconds=1)
    job, gate = task_from(bridge, fakes, "api_stop")
    said = text_of(call(bridge, "ask_phone_exit", {"site": SITE, "reason": "Access denied"},
                        token=TOKENS["vie"], session=job["session_id"]))
    assert "hasn't answered" in said, said
    thread = bridge.get("/v1/threads/resolve", headers=AUTH, params={"agent": "vie", "session_id": "api_stop"})
    thread = thread.json()["thread"]["id"]
    stopped = bridge.post(f"/v1/threads/{thread}/stop", headers=AUTH, json={"agent": "vie"})
    assert stopped.status_code == 200, stopped.text
    gate.set()
    fakes.hermes.rounds = 3
    assert wait_until(lambda: tasks(bridge)[0]["state"] == "done", timeout=30), tasks(bridge)
    assert tasks(bridge)[0].get("reason") == "stopped", tasks(bridge)
    [card] = cards(bridge)
    assert bridge.post("/v1/approve", headers=AUTH, json={"agent": "vie", "run_id": card["run_id"],
                                                          "request_id": card["request_id"], "choice": "once"}).status_code == 200
    time.sleep(QUIET + 5)
    turns = [(s, str(t.get("input"))) for s in ("api_stop", job["session_id"]) for t in resumed(fakes, s)]
    assert turns == [], [(s, t[t.find("<!--bip:card"):][:200]) for s, t in turns]
    assert bridge.logged("a phone card of a task the person stopped: answered, nothing resumes")
