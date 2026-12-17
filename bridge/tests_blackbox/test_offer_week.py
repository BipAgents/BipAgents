"""One fake week, one place. Move yesterday's counters back, keeping cursors and learning."""
import json
import time

import pytest

from bbkit.common import AUTH
from test_offers import offer_cards
from test_plans import answer
from test_smart_offers import add, look, passes, smart_place, talk


def next_day(bridge):
    for name in ("offers", "offer_ideas"):
        path = bridge.state_dir / f"{name}.json"
        if not path.exists():
            continue
        data = json.loads(path.read_text())
        for key in ("made", "answers", "same", "topics"):
            for row in data.get(key, []):
                row["at"] -= 86400
        for agent in data.get("agents", {}).values():
            agent["started"] -= 86400
            # 1.3 stored the time of each delivered report. New bridges ignore this legacy field.
            agent["events"] = [time.time() - 1800]
            agent["last_pass"] = max(0, agent.get("last_pass", 0) - 86400)
            agent["passes"] = [t - 86400 for t in agent.get("passes", [])]
        path.write_text(json.dumps(data))


@pytest.mark.parametrize("light", [False, True], ids=["normal", "one-message-a-day"])
def test_a_week_with_a_morning_routine(bridges, fakes, light):
    bridge = smart_place(bridges, fakes)
    body = {"name": "Point du matin", "schedule": "every day at 08:00",
            "prompt": "Météo à Bordeaux Lac, mes rendez-vous et la semaine."}
    assert bridge.post("/v1/agents/coach/routines", headers=AUTH, json=body).is_success
    assert look(bridge) == []
    rows, results = [], []
    for words, count, topic, use in [
        ("Il me faut des menus pour les enfants", 4, "menus", {"tool": "create_page"}),
        ("Merci", 1, None, None),
        ("Je cours dimanche, un suivi de mon entraînement serait utile", 3, "entraînement",
         {"routine": {"schedule": "every sunday at 08:30", "ends": 6, "prompt": "Bilan de mes sorties de course"}}),
        ("Quel temps à Bordeaux Lac et que dit mon agenda ?", 3, "brief du matin",
         {"routine": {"schedule": "every day at 08:30", "ends": 30, "prompt": "Brief météo Bordeaux Lac et agenda"}}),
        ("Je dois comparer des vélos", 5, "comparatif vélos", {"task": {}}),
        ("Je vais au marché", 3, None, None),
        ("On part en voyage, je pense aux bagages", 3, "bagages", {"tool": "create_page"}),
    ]:
        next_day(bridge)
        rows.extend({**row, "timestamp": time.time()} for row in talk(1 if light else count, words=words))
        rows.append({"role": "assistant", "content": "Point du matin : météo à Bordeaux Lac et agenda."})
        add(fakes, "s1", rows)
        fakes.model.idea_lines = [] if not topic else [
            {"label": f"Je prépare le {topic} ?", "topic": topic, "prompt": f"Prépare le {topic}.",
             "uses": [use], "conversation": "c1"}]
        [run] = look(bridge)
        results.append(run["reason"])
        if run["placed"]:
            [card] = offer_cards(bridge)
            assert card["bip_offer"]["about"] == topic
            assert answer(bridge, card, "deny").is_success
    print(f"week: light={light}, offers={results.count('placed')}, analyses={len(passes(fakes))}, {results}")
    assert len(passes(fakes)) == 7
    assert results == ["placed", "nothing", "placed", "refused", "placed", "nothing", "placed"], results


def test_work_alone_never_starts_a_pass_and_a_duplicate_leaves_the_next_idea(bridges, fakes):
    from test_smart_offers import page_offer

    bridge = smart_place(bridges, fakes)
    body = {"name": "Point du matin", "schedule": "every day at 08:00", "prompt": "Météo et agenda du jour"}
    assert bridge.post("/v1/agents/coach/routines", headers=AUTH, json=body).is_success
    assert look(bridge) == []
    work = [
        {"role": "user", "content": "Mon brief caché\n<!--bip:routine\nRun\n-->"},
        {"role": "assistant", "content": "Brief de Bordeaux Lac"},
        {"role": "user", "content": "Tâche cachée\n<!--bip:task-rules\nRules\n-->"},
        {"role": "user", "content": "⚡ Suivi caché\n<!--bip:trigger\nEvent\n-->"},
    ]
    next_day(bridge)
    add(fakes, "s1", work)
    [run] = look(bridge)
    assert run["reason"] == "nothing new" and passes(fakes) == []
    add(fakes, "s1", work + talk(3, words="Mon agenda, la météo et mes courses"))
    fakes.model.idea_lines = [
        {"label": "Je prépare le point du matin ?", "prompt": "Fais le point chaque matin.",
         "topic": "matin", "uses": [{"routine": {"schedule": "every day at 08:30", "ends": 30,
                                                   "prompt": "Brief météo et agenda"}}], "conversation": "c1"},
        page_offer(conversation="c1"),
    ]
    [run] = look(bridge)
    assert run["placed"] and run["refused"] == 1 and not run["ungrounded"], run
    [chat] = passes(fakes)
    sent = chat["body"]["messages"][1]["content"]
    assert "Bordeaux Lac" not in sent and "caché" not in sent
    [card] = offer_cards(bridge)
    assert card["bip_offer"]["about"] == "Courses"
