"""Second review of fix-created-agent-description (15/11), black-box: what it found, as failing tests.

R2-2: the branch tells an agent's ongoing conversations to rebuild their prompt (`hermes sessions refresh-prompts`)
after a personality, an answer style, a language, a name or a card: Hermes v0.23.1 replays a continuing
conversation's stored system prompt until then. Since 10/12 the approval rule is one for everyone, in every agent's
SOUL.md (approval_level.rs `with_block`): no level of the person's changes it any more.
"""
from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_agents_admin import hermes_args, managed

REFRESH = ["-p", "max", "sessions", "refresh-prompts", "--json"]
RULE = "<!-- bipagents:approval-level -->"


def test_review2_the_one_rule_is_in_every_agents_personality_and_an_old_apps_level_changes_nothing(bridges, fakes):
    """Owner 10/12 (one rule for everyone): the approval rule is in every new agent's SOUL.md from the start; a level
    an older app sends for it changes nothing (its prompt source unchanged, so nothing to tell its conversations)."""
    bridge, home = managed(bridges, fakes)
    assert bridge.post("/v1/agents", headers=AUTH, json={"name": "Max", "kind": "daily", "lang": "fr"}).status_code == 201
    soul_path = home / "profiles" / "max" / "SOUL.md"
    assert wait_until(lambda: RULE in soul_path.read_text()), soul_path.read_text()
    before = soul_path.read_text()
    bridge.commands.clear()
    for value in ("all", "critical"):
        put = bridge.put("/v1/agents/max/approval-level", headers=AUTH, json={"level": value})
        assert put.status_code == 200 and put.json()["level"] == "critical", put.text
    assert soul_path.read_text() == before
    assert REFRESH not in hermes_args(bridge), hermes_args(bridge)
