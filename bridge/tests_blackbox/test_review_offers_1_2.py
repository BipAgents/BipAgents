"""Independent review of bridge-offers-1-2 (29/11): the red tests the unit tests can't reach (a pass's turn, as Hermes
receives it). A fake Hermes and a fake model only."""
import threading
import time

from bbkit.common import sse
from bbkit.mcp import call, not_done, text_of
from bbkit.servers import wait_until
from test_plans import TOKEN
from test_smart_offers import add, look, smart_place, talk

#: What the turn of what only informs must never run (Hermes' names): a background task, a sub-agent, the browser
#: that acts, the computer, the terminal, code, another agent, any write, a message, a schedule, a card, a payment, a
#: connector.
CLOSED = ("mcp__bipagents__start_task", "delegate_task", "browser_navigate", "browser_click", "computer_use", "terminal",
          "execute_code", "mcp__bipagents__ask_agent", "mcp__bipagents__message_agent", "mcp__stealth__browser_navigate",
          "write_file", "patch", "memory", "send_message", "cronjob", "skill_manage", "todo", "clarify",
          "mcp__bipagents__create_page", "mcp__bipagents__offer_act", "mcp__bipagents__plan_propose",
          "mcp__bipagents__routine_schedule", "mcp__bipagents__mail_draft", "mcp__bipagents__calendar_add",
          "mcp__bipagents__heavy_work", "mcp__bipagents__notebook_write", "mcp__bipagents_pay__pay_with_card",
          "mcp__bipagents_vault__vault_login", "mcp__bipconn_garmin__activities", "mcp__bipagents_files__shared_files_write")
#: What it may run (Alex 29/11's list), and Hermes' tool search to reach one of them.
OPEN = ("mcp__bipagents__weather", "mcp__bipagents__route", "mcp__bipagents__map_image", "mcp__bipagents__upcoming_dates",
        "mcp__bipagents__calendar_list", "web_search", "web_extract", "tool_search", "tool_describe", "tool_call")


def direct_turns(fakes):
    return [(rid, r) for rid, r in fakes.hermes.started.items() if "Nobody asked" in (r["input"] or "")]


def hermes_closes(closed, name):
    """Hermes' rule (patch 0024 `is_closed`): an exact name, or a start ending in « * »."""
    return any(name.startswith(c[:-1]) if c.endswith("*") else name == c for c in closed)


def test_review_a_pass_s_direct_turn_can_only_inform(bridges, fakes):
    """R-B (rien d'actif sans accord): the turn a pass starts on its own, nobody having said « Oui », gets every tool of
    the agent: only the hidden note's words keep it to what informs. Its run is a card's (`Kind::Card`: unattended but
    not background), so `start_task` starts a background task within `[jobs] direct_budget_eur` without any card
    (jobs.rs `from_background`), and nothing closes the browser, a sub-agent, another agent, the terminal. The replies
    card's turn closes them (plans/sources.rs `REPLIES_CLOSED_TOOLS`); this one must too. Red: no closed tool.

    (The fix, 29/11: a closed list. Hermes gets every other tool in `closed_tools` as short starts (start_task is in
    « mcp__bipagents__s* »), so the test reads them with Hermes' own rule; and in that run the bridge refuses its own
    tools but the reading ones.)"""
    bridge = smart_place(bridges, fakes, clock_hour=17, gap_hours=0, reading=True)
    assert look(bridge) == []
    add(fakes, "s1", talk(3, words="On va au musée Lumière samedi prochain à Lyon"))
    fakes.model.idea_lines = [{"topic": "Musée Lumière", "label": "Je vérifie les horaires du musée Lumière ?",
                               "prompt": "Vérifie les horaires du musée Lumière à Lyon.",
                               "uses": [{"tool": "web_search"}], "conversation": "c1"}]
    fakes.hermes.run_output = "[SILENT]"
    # the turn the pass starts goes on while the test calls (its events held, its status « running »)
    gate = threading.Event()
    rid = f"r{len(fakes.hermes.started) + 1}"
    fakes.hermes.runs[rid] = [gate, sse("run.completed", run_id=rid, output="[SILENT]")]
    fakes.hermes.rounds = 10_000
    try:
        [run] = look(bridge)
        assert run["reading"] and not run["told"], run
        assert wait_until(lambda: direct_turns(fakes), timeout=20)
        [(started, turn)] = direct_turns(fakes)
        assert started == rid, (started, rid)
        closed = (turn.get("model_options") or {}).get("closed_tools") or []
        assert 0 < len(closed) <= 128, closed
        assert all(isinstance(n, str) and 0 < len(n) <= 200 and not any(c.isspace() for c in n) for n in closed), closed
        for tool in CLOSED:
            assert hermes_closes(closed, tool), (tool, closed)
        for tool in OPEN:
            assert not hermes_closes(closed, tool), (tool, closed)
        # in its run the bridge refuses its own tools but the reading ones, whatever Hermes closes
        assert wait_until(lambda: fakes.hermes.seen(f"/p/coach/v1/runs/{rid}/events"), timeout=20)
        time.sleep(0.3)
        for name, arguments in (("start_task", {"title": "Courses", "prompt": "Fais les courses."}),
                                ("message_agent", {"agent": "vie", "text": "Bonjour"}),
                                ("create_page", {"title": "Liste", "content": "x"})):
            refused = call(bridge, name, arguments, token=TOKEN, session=turn["session_id"])
            assert not_done(refused) and "only informs" in text_of(refused), (name, text_of(refused))
    finally:
        gate.set()
        fakes.hermes.rounds = 0
