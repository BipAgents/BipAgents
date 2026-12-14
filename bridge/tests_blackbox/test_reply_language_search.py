"""The native model receives the reply language rule after a French search. All services are local doubles.
"""
from __future__ import annotations

import json
import sys
from typing import Any, Callable

import pytest

from bbkit.common import AUTH
from bbkit.servers import wait_until
from conftest import managed_install
from test_fresh_rust_install_no_hermes import _StubSearXNG
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="Linux black-box run only")

AGENT = "wellness"
QUESTION = "What is the population of Lyon according to INSEE?"
QUERY = "population Lyon INSEE"
# What the existing search double answers, in French (test_fresh_rust_install_no_hermes._StubSearXNG).
SOURCE_WORDS = ("Lyon compte environ", "habitants selon")
SCRIPTED = "Lyon has about 522,250 inhabitants according to INSEE."
BLOCK_START = "<!-- bipagents:language -->"
BLOCK_END = "<!-- /bipagents:language -->"
# The exact words of the managed block that both engines must receive.
COMMITMENTS = ("current message", "after every tool call", "requested language")

def _text(content: Any) -> str:
    """A message's words, whether its content is a string or a list of parts."""
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        return "\n".join(_text(part.get("text", "")) if isinstance(part, dict) else str(part) for part in content)
    return "" if content is None else str(content)


def _system(body: dict[str, Any]) -> str:
    return "\n\n".join(_text(m.get("content")) for m in body["messages"] if m.get("role") == "system")


def _turn(body: dict[str, Any]) -> tuple[str, list[dict[str, Any]]]:
    """The last message of the person and what follows it in this request."""
    messages = body["messages"]
    last = max((i for i, m in enumerate(messages) if m.get("role") == "user"), default=-1)
    assert last >= 0, [m.get("role") for m in messages]
    return _text(messages[last].get("content")), messages[last + 1:]


def _language_block(system: str) -> str:
    assert system.count(BLOCK_START) == 1 and system.count(BLOCK_END) == 1, system[:400]
    start, end = system.index(BLOCK_START), system.index(BLOCK_END)
    assert start < end
    return system[start:end]


def _search_call(body: dict[str, Any]) -> dict[str, Any]:
    names = {t.get("function", {}).get("name") for t in body.get("tools") or []}
    if "web_search" in names:
        name, arguments = "web_search", {"query": QUERY}
    else:
        # The deferred catalogue: the same search through the engine's batched call.
        name, arguments = "tool_call", {"calls": [{"name": "web_search", "arguments": {"query": QUERY}}]}
    return {"tool_calls": [{"index": 0, "id": "tc_language_search", "type": "function",
                            "function": {"name": name, "arguments": json.dumps(arguments)}}]}


def _exchange(bridges, fakes, final: Callable[[dict[str, Any]], dict[str, Any]]) -> dict[str, Any]:
    """One English turn with one French search on a French managed agent of the native engine."""
    decisions: list[dict[str, Any]] = []
    finals: list[dict[str, Any]] = []
    shown: list[str] = []

    def model(body: dict[str, Any]) -> dict[str, Any]:
        if not body.get("stream"):
            return {"content": "Population of Lyon"}
        _, after = _turn(body)
        if not any(m.get("role") == "tool" for m in after):
            decisions.append(body)
            return _search_call(body)
        finals.append(body)
        spec = final(body)
        shown.append(spec.get("content", ""))
        return spec

    search = _StubSearXNG().start()
    fake = MockOpenAI(model).start()
    try:
        b = _setup_rust_bridge(bridges, fake.url, search.url)
        b.stop()
        b.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"
        # The agent becomes one the bridge manages: its SOUL.md is then rendered by the product alone.
        managed_install(b, fakes, agents=(), rust_agent=True)
        b.config["agents"]["Wellness"]["hermes_url"] = fakes.hermes.url + "/p/" + AGENT
        b.start()
        changed = b.put(f"/v1/agents/{AGENT}/language", headers=AUTH, json={"lang": "fr"})
        assert changed.status_code == 200 and changed.json() == {"id": AGENT, "language": "fr"}, changed.text
        settings = b.get(f"/v1/agents/{AGENT}/settings", headers=AUTH)
        assert settings.status_code == 200 and settings.json()["language"] == "fr", settings.text

        main = b.get("/v1/threads/main", headers=AUTH, params={"agent": AGENT})
        assert main.status_code == 200, main.text
        sent = b.post(f"/v1/threads/{main.json()['id']}/messages", headers=AUTH,
                      json={"agent": AGENT, "client_id": "language-after-search-1", "text": QUESTION})
        assert sent.status_code in (200, 201, 202), sent.text

        def page() -> dict[str, Any]:
            answer = b.get("/v1/threads/main/timeline", headers=AUTH, params={"agent": AGENT})
            assert answer.status_code == 200, answer.text
            return answer.json()

        def replies() -> list[str]:
            return [_text(i.get("text")) for i in page()["items"] if i.get("role") == "agent"]

        def done() -> bool:
            return bool(shown) and (page().get("pending") or {}).get("run") is None and bool(replies())

        assert wait_until(done, timeout=30), (
            len(decisions), len(finals), search.queries, b.log_tail(20))
        return dict(decisions=decisions, finals=finals, shown=shown, queries=list(search.queries), replies=replies(),
                    streams=sum(bool(c.get("stream")) for c in fake.calls))
    finally:
        fake.stop()
        search.stop()


def _check_conditions(seen: dict[str, Any]) -> dict[str, Any]:
    """The question, the source and the proactive language all survive the tool call."""
    assert len(seen["decisions"]) == len(seen["finals"]) == 1 and seen["streams"] == 2, (
        len(seen["decisions"]), len(seen["finals"]), seen["streams"])
    assert seen["queries"] == [QUERY], seen["queries"]
    second = seen["finals"][0]
    asked, after = _turn(second)
    assert QUESTION in asked, asked
    roles = [m.get("role") for m in after]
    assert roles[:1] == ["assistant"] and roles.count("tool") == 1, roles
    source = _text(after[roles.index("tool")].get("content"))
    assert all(words in source for words in SOURCE_WORDS), source[:400]
    system = _system(second)
    block = _language_block(system)
    assert "write in French." in block, block[:300]
    # One prompt for the whole turn: the rule is not something added or lost after the tool.
    assert _system(seen["decisions"][0]) == system
    return dict(system=system, block=block, asked=asked, source=source)


def test_language_rule_is_in_the_request_after_a_french_search(bridges, fakes):
    """Transmission only. The answer is scripted by the double: its language proves nothing."""
    seen = _exchange(bridges, fakes, lambda _: {"content": SCRIPTED})
    parts = _check_conditions(seen)
    missing = [words for words in COMMITMENTS if words not in parts["block"]]
    elsewhere = [words for words in missing if words in parts["system"]]
    assert not missing, dict(missing_from_language_block=missing, found_outside_the_block=elsewhere)
    # The scripted words arrive as they are: the bridge neither translates nor rewrites them.
    assert [" ".join(r.split()) for r in seen["replies"]].count(SCRIPTED) == 1, seen["replies"]
    print("LANGUAGE_RULE transmitted=1 second_request=1 search_requests=1 generation=not-exercised", flush=True)
