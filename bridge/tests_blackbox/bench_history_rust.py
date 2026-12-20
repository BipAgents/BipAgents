"""Run with BRIDGE_CMD='<binary> serve' python -m pytest -qs tests_blackbox/bench_history_rust.py.

Identical scripted plans on either binary. The serial and grouped schedules measure
the cost of following each plan, not the probability that a model will choose it.
Only loopback services and synthetic data. No model key or live account required.
"""
import http.server
import json
import re
import sqlite3
import threading
import time
from pathlib import Path
from urllib.parse import parse_qs, urlparse

import pytest

from bbkit.common import AUTH, read_sse
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import send


class Search(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        city = parse_qs(urlparse(self.path).query)["q"][0]
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps({"results": [{"title": city, "url": f"https://example.test/{city}",
                                                  "content": f"fare={FARES[city]}"}]}).encode())


FARES = {"Lyon": 32, "Nice": 48, "Lille": 25}
FITNESS = {"steps": 8234, "sleep": 452, "pulse": 62, "run": 38, "water": 1700, "distance": 6410}
FACTS = ["Léonie Martin", "8 750 pas", "14 mars à 09:35", "vélo", "sans lactose", "réserver la salle"]


def seed(profile, session, extra):
    rows = []
    for i in range(52 + extra):
        text = f"Journal {i}. " + "Le parc est calme et le chemin est dégagé. " * 34
        if i == 0:
            text += "Mon coach s’appelle Léonie Martin. Objectif 8 750 pas."
        if i == 3:
            text += "Rendez-vous le 14 mars à 09:35. Je préfère les repas sans lactose."
        answer = "D'accord. " + "Voici les notes de la journée. " * 44
        if i == 16:
            answer += "Décision prise ensemble pour le sport : vélo. Reste à réserver la salle."
        rows.extend([(session, "user", text), (session, "assistant", answer)])
    with sqlite3.connect(profile / "state.db") as db:
        db.execute("UPDATE sessions SET title='Bench',title_source='user' WHERE id=?", (session,))
        db.executemany("INSERT INTO messages(session_id,role,content,timestamp) VALUES(?,?,?,1)", rows)


def run(bridge, thread, key, text):
    response = send(bridge, thread, f"bench-{key}", text)
    assert response.is_success, response.text
    sent = response.json()
    assert sent["state"] == "started", sent
    with bridge.stream("GET", f"/v1/runs/{sent['run_id']}/events?agent=wellness", headers=AUTH) as response:
        events = read_sse(response)
    assert events[-1][0] == "run.completed", events[-1][0]
    return sent["tip"], events[-1][1]["output"]


@pytest.mark.parametrize("case,grouped", [(c, g) for c in ("wellness", "search", "routine")
                                          for g in (False, True)] + [("recall", False)])
def test_turn(bridges, case, grouped):
    tasks = {
        "wellness": [("terminal", {"command": f"grep '^value=' {k}.txt"}) for k in FITNESS],
        "search": [("web_search", {"query": city}) for city in FARES],
        "routine": [("read_file", {"path": f"/workspace/{k}.txt"}) for k in ("steps", "water")],
        "recall": [],
    }
    reads = tasks[case]
    steps = ([reads] if grouped else [[r] for r in reads])
    if case == "routine":
        steps.append([("mcp__bipagents__routine_schedule", {"action": "create", "name": "Hydration",
                       "prompt": "Check water and steps.", "schedule": "every day at 09:00"})])
    results = []
    calls = []

    def respond(body):
        if not body.get("stream"):
            return {"content": "OK"}
        messages = body["messages"]
        if "Bench warmup" in str(messages[-1]):
            return {"content": "Ready."}
        calls.append(body)
        results[:] = [m["content"] for m in messages if m["role"] == "tool"]
        if len(calls) <= len(steps):
            return {"tool_calls": [
                {"index": i, "id": f"call{len(calls)}_{i}", "type": "function",
                 "function": {"name": name, "arguments": json.dumps(args)}}
                for i, (name, args) in enumerate(steps[len(calls) - 1])]}
        if case == "recall":
            history = "\n".join(str(m.get("content")) for m in messages[1:-1])
            patterns = [r"appelle ([^.]*)", r"Objectif ([^.]*)", r"Rendez-vous le ([^.]*)",
                        r"sport : ([^.]*)", r"repas ([^.]*)", r"Reste à ([^.]*)"]
            return {"content": " / ".join(m[1] if (m := re.search(p, history)) else "?" for p in patterns)}
        return {"content": "Values " + " ".join(re.findall(r"(?:value|fare)=(\d+)", "\n".join(results)))}

    search = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Search)
    threading.Thread(target=search.serve_forever, daemon=True).start()
    model = MockOpenAI(respond).start()
    try:
        bridge = _setup_rust_bridge(bridges, model.url, f"http://127.0.0.1:{search.server_port}", local=True)
        assert bridge.get("/health").json()["engine"] == "rust"
        profile = Path(bridge.config["hermes"]["home"]) / "profiles/wellness"
        for name, value in FITNESS.items():
            (profile / "workspace" / f"{name}.txt").write_text(f"value={value}\n")
        thread = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
        session, _ = run(bridge, thread, "init", "Bench warmup")
        seed(profile, session, 25 if case == "recall" else 0)
        calls.clear()
        start = time.monotonic()
        _, answer = run(bridge, thread, "measure", {
            "wellness": "Summarize my six wellness records.",
            "search": "Compare fares for Lyon, Nice and Lille.",
            "routine": "Read steps and water, then create a daily hydration reminder at 9.",
            "recall": "Recall my coach, goal, appointment, sport, diet and outstanding task.",
        }[case])
        elapsed = time.monotonic() - start
        estimates = [round(len(json.dumps(c, ensure_ascii=False, separators=(",", ":")).encode()) / 3)
                     for c in calls]
        assert len(calls) == len(steps) + 1 and len(results) == sum(map(len, steps))
        summary = calls[0]["messages"][1]["content"].startswith("[Résumé automatique")
        print(json.dumps(dict(case=case, grouped=grouped, seconds=round(elapsed, 3), calls=len(calls),
                              estimated_tokens=estimates, summary=summary, answer=answer), ensure_ascii=False))
        if case == "recall":
            assert summary and answer.split(" / ") == FACTS
        else:
            expected = {"wellness": list(FITNESS.values()), "search": list(FARES.values()), "routine": [8234, 1700]}
            assert answer == "Values " + " ".join(map(str, expected[case])), results
        if case == "routine":
            jobs = bridge.get("/v1/agents/wellness/routines", headers=AUTH).json()["jobs"]
            assert any(j["name"] == "Hydration" for j in jobs), jobs
    finally:
        model.stop()
        search.shutdown()
        search.server_close()
