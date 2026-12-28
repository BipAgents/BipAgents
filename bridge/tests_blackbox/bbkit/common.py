"""Constants and small helpers shared by the fakes and the tests (the same values as tests/conftest.py)."""
from __future__ import annotations

import contextlib
import json
import os
import struct
import threading
import re
import time
import uuid
from typing import Any

import httpx

BRIDGE_KEY = "test-bridge-key-0123456789abcdef0123456789"
HERMES_KEY = "hermes-wellness-key-xyz"
AUTH = {"Authorization": f"Bearer {BRIDGE_KEY}"}
# An address on the Internet, as the bridge sees it through X-Forwarded-For from 127.0.0.1 (uvicorn's
# `proxy_headers` with `forwarded_allow_ips="127.0.0.1"`): wrong keys are only counted for such addresses.
REMOTE = "203.0.113.50"

# The Hermes session of the run whose tool call this thread makes (bbkit/model.py `ScriptedModel.tool` sets it while
# the call runs): Hermes says it in each tools/call's `_meta` to a server registered with `call_context: true` (patch
# 0028), as the bridge registers its own (agent_tools.rs), so the bridge tells an agent's runs apart (a conversation's
# turn and a background task at once) instead of guessing (runs.rs `turn_of`).
CALL_SESSION_META = "hermes-agent/session_id"
calling = threading.local()


def call_params(name: str, arguments: Any) -> dict:
    """A tools/call's params as the agent's Hermes sends them: its session in `_meta` when a run makes the call."""
    params = {"name": name, "arguments": arguments}
    session = getattr(calling, "session", None)
    if session:
        params["_meta"] = {CALL_SESSION_META: session}
    return params


def make_wav(pcm: bytes, rate: int = 24000, channels: int = 1, bits: int = 16, tag: int = 1) -> bytes:
    block = channels * bits // 8
    fmt = struct.pack("<HHIIHH", tag, channels, rate, rate * block, block, bits)
    return (b"RIFF" + struct.pack("<I", 4 + 8 + len(fmt) + 8 + len(pcm)) + b"WAVE"
            + b"fmt " + struct.pack("<I", len(fmt)) + fmt + b"data" + struct.pack("<I", len(pcm)) + pcm)


def pcm_for(text: str) -> bytes:
    """Deterministic fake audio: one int16 sample per character."""
    return b"".join(struct.pack("<h", (ord(c) % 3000)) for c in text)


def sse(event_type: str, **data: Any) -> str:
    payload = {"event": event_type, **data}
    return f"event: {event_type}\ndata: {json.dumps(payload)}\n\n"


def read_sse(resp, timeout: float = 120.0) -> list:
    """(event, data) pairs of an SSE response (httpx streaming response) until it ends; keepalives skipped. A stream
    that never ends fails after `timeout` s: its keepalives (every 25 s) would keep the client's read timeout from ever
    firing, and the run would hang instead of failing."""
    events, name = [], None
    deadline = time.monotonic() + timeout
    for line in resp.iter_lines():
        if time.monotonic() > deadline:
            raise AssertionError(f"the event stream did not end within {timeout:g} s; read so far: {events}")
        if line.startswith("event: "):
            name = line[len("event: "):]
        elif line.startswith("data: "):
            events.append((name, json.loads(line[len("data: "):])))
    return events


def run_has(bridge, run_id: str, kind: str, agent: str = "wellness", timeout: float = 10.0,
            tool: str | None = None) -> bool:
    """The bridge's hub has the run's event `kind` (read from its stream, which replays the run from its start, on a
    connection of its own); `tool`: the one about this tool. What to wait for before a call that depends on where the
    run is: the stream only asked for (`seen(…/events)`) says nothing of what the bridge read of it."""
    event = None
    deadline = time.monotonic() + timeout
    try:
        with httpx.Client(base_url=bridge.url, headers=AUTH, timeout=timeout) as client:
            with client.stream("GET", f"/v1/runs/{run_id}/events", params={"agent": agent}) as resp:
                for line in resp.iter_lines():
                    if line.startswith("event: "):
                        event = line[len("event: "):]
                        if event == kind and tool is None:
                            return True
                    elif event == kind and line.startswith("data: ") and json.loads(line[len("data: "):]).get("tool") == tool:
                        return True
                    if time.monotonic() > deadline:
                        return False
    except httpx.TimeoutException:
        return False
    return False


@contextlib.contextmanager
def on_screen(bridge, agent: str = "wellness", thread: str = "main"):
    """The app shows that conversation: its event stream open with `thread=` (presence: nothing pushed for it). Entered
    once the stream's first line came: the bridge counts the conversation on screen before it answers (a fixed half
    second was not always enough on a loaded machine, 15/11)."""
    opened, stop = threading.Event(), threading.Event()
    clients = []

    def watch():
        client = httpx.Client(base_url=bridge.url, headers=AUTH, timeout=30)
        clients.append(client)
        try:
            with client.stream("GET", "/v1/threads/events", params={"agent": agent, "thread": thread}) as resp:
                for _ in resp.iter_lines():
                    opened.set()
                    if stop.is_set():
                        return
        except Exception:  # noqa: BLE001 - closed under it once stopped (below): only a cut before that is an error
            if not stop.is_set():
                raise
        finally:
            client.close()

    watcher = threading.Thread(target=watch, daemon=True)
    watcher.start()
    assert opened.wait(30), "the conversation's event stream never opened"
    try:
        yield
    finally:
        # stopped and closed (10/12: a watcher left reading a stream the bridge then reset raised in its thread)
        stop.set()
        for client in clients:
            client.close()
        watcher.join(10)


def app_turn(bridge, fakes, text: str, session: str, agent: str = "wellness", hermes_agent: str = "") -> str:
    """A turn the app starts in the conversation holding `session` (its one sending route,
    `POST /v1/threads/{id}/messages`): the bridge starts it on Hermes and follows it (the run hub). The session is
    made in the fake Hermes when it has none of that name. The run's id."""
    if session not in fakes.hermes.sessions.get(hermes_agent, {}):
        fakes.hermes.add_session(session, [], agent=hermes_agent)
    thread = bridge.get("/v1/threads/resolve", headers=AUTH, params={"agent": agent, "session_id": session})
    assert thread.status_code == 200, thread.text
    sent = bridge.post(f"/v1/threads/{thread.json()['thread']['id']}/messages", headers=AUTH,
                       json={"agent": agent, "client_id": str(uuid.uuid4()), "text": text})
    assert sent.status_code == 200 and sent.json()["state"] == "started", sent.text
    return sent.json()["run_id"]


def follow_run(bridge, run_id: str, agent: str = "wellness") -> list:
    """The run's events as an app follows them (`GET /v1/runs/{id}/events`), until its end."""
    with bridge.stream("GET", f"/v1/runs/{run_id}/events", params={"agent": agent}, headers=AUTH) as resp:
        assert resp.status_code == 200, resp.read()
        return read_sse(resp)


def words_of(run_input) -> Any:
    """What the person wrote, without the notes the bridge puts before it (`<!--bip:now …-->`, threads/send.rs)."""
    return re.sub(r"^(?:<!--.*?-->\s*)+", "", run_input, flags=re.S) if isinstance(run_input, str) else run_input


def in_session(bridge, payload, session: str) -> bool:
    """A push's conversation (`c`, a thread of the bridge) holds this Hermes session (docs/conversations.md §9.3)."""
    thread = payload.get("c")
    if not thread:
        return False
    found = bridge.get(f"/v1/threads/{thread}", headers=AUTH).json()
    return any(s["session_id"] == session for s in found.get("segments", []))


def pushed_text(bridge, payload) -> str:
    """The text a push's extension shows: its journal row's (`GET /v1/notifications/{n}`)."""
    return bridge.get(f"/v1/notifications/{payload['n']}", headers=AUTH).json().get("preview")


def answered(bridge, agent: str) -> list:
    """The decisions the bridge kept for an agent's conversations (approvals_log.rs), oldest first: what the timeline
    shows as answered approvals."""
    path = bridge.data / "approvals" / f"{agent}.jsonl"
    rows = [json.loads(line) for line in path.read_text().splitlines() if line.strip()] if path.exists() else []
    return sorted([r for r in rows if r.get("choice")], key=lambda r: r.get("at") or 0)


def tasks(bridge, agent=None) -> list:
    """The background tasks as the bridge keeps them (`<data>/jobs/<id>.json`), oldest first: no route shows them since
    1.2 (Alex 28/11: sub-tasks are invisible), so the tests read the files."""
    folder = bridge.data / "jobs"
    found = [json.loads(p.read_text()) for p in sorted(folder.glob("t*.json"))] if folder.exists() else []
    found = [t for t in found if agent is None or t.get("agent") == agent]
    return sorted(found, key=lambda t: t.get("created") or 0)


def boite_items(bridge, agent=None) -> list:
    """The Boîte as the apps read it: the journal's `boite` rows, oldest first, each as its message."""
    params = {"limit": 500, **({"agent": agent} if agent else {})}
    rows = bridge.get("/v1/notifications", headers=AUTH, params=params).json()["notifications"]
    return [{"id": r["ref"], "agent": r["agent"], "session_id": r["session_id"], "created_at": r["created_at"],
             **r["boite"]} for r in reversed(rows) if r["type"] == "boite" and "boite" in r]


def boite_message(bridge, fakes, text: str, name: str = "Le point", notify: bool = True) -> dict:
    """A message in the Boîte as the bridge's own producers put one there: a routine's report (made by the app, run
    now, its turn answering `text`; notify False: a muted routine makes none now, see routines.rs). Returns the Boîte's item once stored."""
    from .servers import wait_until
    made = bridge.post("/v1/agents/wellness/routines", headers=AUTH,
                       json={"name": name, "schedule": "every day at 7:00", "prompt": "Fais le point."})
    assert made.status_code == 200, made.text
    if not notify:
        muted = bridge.put(f"/v1/cron-jobs/wellness/{made.json()['job']['id']}", headers=AUTH, json={"notify": False})
        assert muted.status_code == 200, muted.text
    before = {i["id"] for i in boite_items(bridge)}
    fakes.hermes.run_output = text
    assert bridge.post(f"/v1/routines/{made.json()['job']['id']}/run", headers=AUTH).status_code == 200

    def new():
        return [i for i in boite_items(bridge) if i["id"] not in before]

    assert wait_until(new, timeout=20)
    return new()[0]


class _Said:
    """What `set_links` answers: the status of the call that failed, else 200 (as the older route's)."""

    def __init__(self, status_code: int, body: dict):
        self.status_code = status_code
        self._body = body

    def json(self) -> dict:
        return self._body


def set_links(bridge, links) -> _Said:
    """What an older app's `PUT /v1/agent-links {links}` (gone with 1.2) asked, said through the rules' own routes:
    each linked household's two ways (`only` the agents the pairs name, `none` when none), « Parle à tes agents » on
    when the family's agent is in a pair. A pair between this place's own agents asks nothing: they write to each
    other by default (bridge-rs/src/rules.rs, 1.2). `links`: [{"from", "to"}] or [(from, to)]."""
    pairs = [(x["from"], x["to"]) if isinstance(x, dict) else tuple(x) for x in links]
    screen = bridge.get("/v1/agent-rules", headers=AUTH).json()
    status, last = 200, screen
    for household in [h["id"] for h in screen.get("households", [])]:
        tail = f"__{household}"
        out = [to[: -len(tail)] for _, to in pairs if to.endswith(tail)]
        into = [to for frm, to in pairs if frm.endswith(tail)]
        for way, agents in (("out", out), ("in", into)):
            body = {"way": way, "mode": "only", "agents": agents} if agents else {"way": way, "mode": "none"}
            r = bridge.put(f"/v1/agent-rules/households/{household}", headers=AUTH, json=body)
            if r.status_code != 200:
                status = r.status_code
            else:
                last = r.json()
    family = [a["id"] for a in screen.get("family", [])]
    if family:
        r = bridge.put("/v1/agent-rules/family", headers=AUTH, json={"on": any(frm in family for frm, _ in pairs)})
        if r.status_code != 200:
            status = r.status_code
        else:
            last = r.json()
    return _Said(status, last)


def agents_listed(bridge) -> list:
    """The agents an older app's `GET /v1/agent-links` listed (gone with 1.2), from `GET /v1/agent-rules`: this
    place's (`id`, `name`, `managed`, `family` for the family's agent) then the linked households' as their bridges
    list them (`theirs__household`, « Name (Household) », `managed` false, `household`)."""
    screen = bridge.get("/v1/agent-rules", headers=AUTH).json()
    out = []
    for a in screen.get("agents", []):
        item = {"id": a["id"], "name": a["name"], "managed": a.get("managed", False)}
        if a.get("family"):
            item["family"] = True
        out.append(item)
    for h in screen.get("households", []):
        for theirs in h.get("agents", []):
            out.append({"id": f"{theirs['id']}__{h['id']}", "name": f"{theirs['name']} ({h.get('name') or h['id']})",
                        "managed": False, "household": h["id"]})
    return out


def links_listed(bridge) -> list:
    """What works now between agents (`GET /v1/agent-rules` `effective.links`): [{"from", "to"}]."""
    return bridge.get("/v1/agent-rules", headers=AUTH).json()["effective"]["links"]


def set_initiative(bridge, agent: str, level: str) -> _Said:
    """« Initiative » is fixed at « Intelligente » since 1.2 (its route is gone, agent_proactive.rs): a test that needs
    another level for what it looks at writes the bridge's own file, as a 1.1 bridge kept it (read until the next
    start drops it)."""
    path = bridge.state_dir / "agent_proactive.json"
    levels = json.loads(path.read_text()).get("levels", {}) if path.exists() else {}
    if level == "smart":
        levels.pop(agent, None)
    else:
        levels[agent] = level
    path.write_text(json.dumps({"levels": levels}))
    os.chmod(path, 0o600)
    return _Said(200, {"id": agent, "level": level})


def given_before(bridge, agent: str, key: str) -> None:
    """A « Toujours » the person gave before 1.2 (the cards no longer offer it, approval_level.rs): written in the
    bridge's own file, as a 1.1 bridge kept it; it still applies."""
    path = bridge.state_dir / "approval-level.json"
    book = json.loads(path.read_text()) if path.exists() else {}
    book.setdefault("always", {}).setdefault(agent, {})[key] = time.time()
    path.write_text(json.dumps(book))
    os.chmod(path, 0o600)


def last_message(body):
    """The last message a model was sent, the clock's line aside: the engine adds that line alone, last, when the
    minute has turned since the one before (local_time.rs `clock_update`; CI of 28/12, 10:06)."""
    return next(m for m in reversed(body["messages"])
                if not re.fullmatch(r"<!--bip:now [^>]*-->", str(m.get("content")).strip()))
