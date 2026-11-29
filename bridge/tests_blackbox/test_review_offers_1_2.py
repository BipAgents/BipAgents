"""Independent review of bridge-offers-1-2 (29/11): the red tests the unit tests can't reach (a pass's turn, as Hermes
receives it). A fake Hermes and a fake model only."""
from bbkit.servers import wait_until
from test_offers_direct import TOLD, weather
from test_smart_offers import add, look, smart_place, talk


def direct_turns(fakes):
    return [(rid, r) for rid, r in fakes.hermes.started.items() if "Nobody asked" in (r["input"] or "")]


def test_review_a_pass_s_direct_turn_can_only_inform(bridges, fakes):
    """R-B (rien d'actif sans accord): the turn a pass starts on its own, nobody having said « Oui », gets every tool of
    the agent: only the hidden note's words keep it to what informs. Its run is a card's (`Kind::Card`: unattended but
    not background), so `start_task` starts a background task within `[jobs] direct_budget_eur` without any card
    (jobs.rs `from_background`), and nothing closes the browser, a sub-agent, another agent, the terminal. The replies
    card's turn closes them (plans/sources.rs `REPLIES_CLOSED_TOOLS`); this one must too. Red: no closed tool."""
    bridge = smart_place(bridges, fakes, gap_hours=0)
    assert look(bridge) == []
    add(fakes, "s1", talk(3, words="C'est l'anniversaire de Léa samedi prochain"))
    fakes.model.idea_lines = [dict(weather(), conversation="c1")]
    fakes.hermes.run_output = TOLD
    [run] = look(bridge)
    assert run["told"], run
    assert wait_until(lambda: direct_turns(fakes), timeout=20)
    [(_, turn)] = direct_turns(fakes)
    closed = (turn.get("model_options") or {}).get("closed_tools") or []
    for tool in ("start_task", "delegate_task", "browser_", "terminal", "execute_code", "ask_agent"):
        assert any(tool in t for t in closed), (tool, closed)
