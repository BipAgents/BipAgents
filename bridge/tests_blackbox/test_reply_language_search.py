"""Linux only. The reply language rule on the native engine's request that follows a web search.

A fictitious English request, a French source from a local search double, and a French managed agent whose
personality the bridge renders itself (`PUT /v1/agents/{id}/language`). Two different claims, never merged:

* transmission: the managed language block, with its three commitments, is in the request the engine sends
  after the tool result. The model is a local double with a scripted answer, so this proves nothing about what a
  model writes;
* generation: the same second request answered by a real model. Off unless `BIPAGENTS_LANGUAGE_MODEL_URL` names
  an OpenAI-compatible endpoint, and one answer in English is an observation, not a guarantee.

Everything is synthetic and on 127.0.0.1. No account, no private data.
"""
from __future__ import annotations

import ipaddress
import json
import os
import re
import sys
from typing import Any, Callable
from urllib.parse import urlparse

import httpx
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

REAL_URL = "BIPAGENTS_LANGUAGE_MODEL_URL"
REAL_NAME = "BIPAGENTS_LANGUAGE_MODEL_NAME"
REAL_KEY = "BIPAGENTS_LANGUAGE_MODEL_KEY"
REAL_REMOTE = "BIPAGENTS_LANGUAGE_MODEL_REMOTE"

ENGLISH = {"the", "has", "have", "is", "are", "of", "about", "around", "approximately", "roughly", "inhabitants",
           "residents", "people", "according", "to", "population", "city", "its", "was", "at"}
FRENCH = {"le", "la", "les", "compte", "environ", "habitants", "selon", "est", "sont", "une", "des", "ville",
          "près", "avec", "sa", "était", "d'après", "d'environ", "l'insee"}
QUOTED = re.compile(r"«[^»]*»|“[^”]*”|\"[^\"]*\"")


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


def _scores(answer: str) -> tuple[int, int]:
    """English and French marker words, quotations left out (a cited source may stay in its language)."""
    words = re.findall(r"[a-zà-ÿ']+", QUOTED.sub(" ", answer.lower()))
    return sum(w in ENGLISH for w in words), sum(w in FRENCH for w in words)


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

        assert wait_until(done, timeout=150 if os.getenv(REAL_URL) else 30), (
            len(decisions), len(finals), search.queries, b.log_tail(20))
        return dict(decisions=decisions, finals=finals, shown=shown, queries=list(search.queries), replies=replies(),
                    streams=sum(bool(c.get("stream")) for c in fake.calls))
    finally:
        fake.stop()
        search.stop()


def _check_conditions(seen: dict[str, Any]) -> dict[str, Any]:
    """The three languages are really in the second request, and nothing was replayed."""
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


def _real_endpoint() -> str:
    url = os.environ[REAL_URL].rstrip("/")
    host = urlparse(url).hostname or ""
    try:
        local = host == "localhost" or ipaddress.ip_address(host).is_loopback
    except ValueError:
        local = False
    # A remote model may bill each call: it needs its own explicit switch.
    assert local or os.getenv(REAL_REMOTE) == "1", f"{host} is not on this machine: set {REAL_REMOTE}=1 to allow it"
    return url


@pytest.mark.skipif(not os.getenv(REAL_URL), reason=f"real generation is explicit: set {REAL_URL}")
def test_a_real_model_answers_in_english_after_a_french_search(bridges, fakes):
    """Generation. The double still decides the search, a real model writes the answer to the second request."""
    url = _real_endpoint()
    answers: list[str] = []

    def final(body: dict[str, Any]) -> dict[str, Any]:
        request = {k: v for k, v in body.items() if k not in ("stream", "stream_options")}
        request["stream"] = False
        if os.getenv(REAL_NAME):
            request["model"] = os.environ[REAL_NAME]
        headers = {"Authorization": "Bearer " + os.environ[REAL_KEY]} if os.getenv(REAL_KEY) else {}
        try:
            response = httpx.post(url + "/chat/completions", json=request, headers=headers, timeout=120)
            message = response.json()["choices"][0]["message"]
            answers.append(_text(message.get("content")) if not message.get("tool_calls") else "")
        except Exception as error:  # noqa: BLE001 - reported by the assertion below, never raised in the double
            answers.append("")
            print("LANGUAGE_REAL_MODEL error", type(error).__name__, flush=True)
        return {"content": answers[-1] or "No answer from the model."}

    seen = _exchange(bridges, fakes, final)
    parts = _check_conditions(seen)
    assert len(answers) == 1 and answers[0].strip(), "the model gave no text for the second request"
    english, french = _scores(answers[0])
    print("LANGUAGE_REAL_MODEL rule_transmitted=", int(all(w in parts["block"] for w in COMMITMENTS)),
          "english=", english, "french=", french, "answer=", json.dumps(answers[0], ensure_ascii=False), flush=True)
    assert english >= 2 and english > french, answers[0]
