"""A new agent's first questions stay in its own conversation (Alex 11/12/2026, 20:05, Android: « quand je crée un
nouvel agent, la première chose qu'il fait, c'est créer des cartes avec des questions dedans. Après avoir validé ces
questions, ces questions apparaissent dans le chat avec Bip qui l'a créé au lieu de le faire apparaître dans le chat
classique »).

Bip proposes an agent (propose_agent), the person taps « Créer X »: the bridge makes it and launches it (launch.rs),
its first turn asks its questions (Hermes' clarify). The questions, the answers and what comes after them belong to
the NEW agent's main conversation; Bip's conversation gets nothing of them (at most one short « J'ai créé X » line)."""
import json
import threading
import time

from bbkit.common import AUTH
from bbkit.common import sse
from bbkit.fakes import CLOSE
from bbkit.mcp import call, give_token, text_of
from bbkit.servers import wait_until
from test_guide import place

GUIDE_TOKEN = "guide-token-0123456789abcdefghijkl"
QUESTION = "Combien de sorties par semaine veux-tu faire ?"
ANSWER = "Trois"
REPLY = "Super, trois sorties : je prépare ta première semaine."


class Scripts(dict):
    """The fake Hermes' run scripts, chosen when the bridge reads a run: the launch turn of the new agent (its hidden
    `<!--bip:launch` note) asks one question and waits for its answer; every other turn ends at once, empty."""

    def __init__(self, hermes, gate):
        super().__init__()
        self.hermes, self.gate = hermes, gate

    def _script(self, run):
        started = self.hermes.started.get(run)
        if started is None:
            return None
        if "<!--bip:launch" in (started.get("input") or ""):
            return [sse("run.started", run_id=run),
                    sse("clarify.request", run_id=run, prompt_id="q-1", execution_generation=2,
                        questions=[{"id": "q", "question": QUESTION, "choices": ["Deux", "Trois", "Quatre"]}]),
                    self.gate, sse("run.completed", run_id=run, output=REPLY), CLOSE]
        return [sse("run.completed", run_id=run, output=""), CLOSE]

    def __contains__(self, run):
        return dict.__contains__(self, run) or self._script(run) is not None

    def __getitem__(self, run):
        if not dict.__contains__(self, run):
            script = self._script(run)
            if script is None:
                raise KeyError(run)
            dict.__setitem__(self, run, script)
        return dict.__getitem__(self, run)

    def get(self, run, default=None):
        return self[run] if run in self else default


def timeline(bridge, agent):
    return bridge.get("/v1/threads/main/timeline", headers=AUTH, params={"agent": agent}).json()


def texts(page):
    return [i.get("text") or "" for i in page["items"]]


def test_a_new_agents_first_questions_and_answers_stay_in_its_own_conversation(bridges, fakes):
    bridge, _ = place(bridges, fakes, agents=("coach",))
    gate = threading.Event()
    fakes.hermes.runs = Scripts(fakes.hermes, gate)
    fakes.hermes.rounds = 10_000   # a run's status says « running » until its script ends
    # Bip, the guide, asked to make an agent (« Demander à Bip »): its main conversation is the one the person is in
    started = bridge.post("/v1/guide/create-agent", headers=AUTH, json={"lang": "fr"})
    assert started.status_code == 200, started.text
    bip = started.json()["agent"]["id"]
    assert wait_until(lambda: timeline(bridge, bip)["pending"].get("run") is None, timeout=30), bridge.log_tail()
    bip_before = timeline(bridge, bip)
    give_token(bridge, bip, GUIDE_TOKEN)
    made = call(bridge, "propose_agent", {"kind": "wellness", "name": "Forme", "role": "Me préparer au semi-marathon",
                                          "tone": "motivant", "for": "me", "handover": "Court le matin."},
                token=GUIDE_TOKEN)
    assert not made["isError"], text_of(made)
    card = bridge.get("/v1/guide", headers=AUTH).json()["proposals"][0]
    # the person taps « Créer Forme » in Bip's conversation
    accepted = bridge.post(f"/v1/guide/proposals/{card['id']}/accept", headers=AUTH, json={"lang": "fr"})
    assert accepted.status_code == 201, accepted.text
    out = accepted.json()
    forme = out["agent"]["id"]
    assert out["launched"] is True, out

    # its launch turn starts in ITS main conversation and asks its question there
    def launch_run():
        return next((run for run, r in list(fakes.hermes.started.items())
                     if r["agent"] == forme and "<!--bip:launch" in (r["input"] or "")), None)
    assert wait_until(launch_run, timeout=60), bridge.log_tail()
    run = launch_run()
    assert wait_until(lambda: timeline(bridge, forme)["pending"]["questions"], timeout=30), bridge.log_tail()
    asked = timeline(bridge, forme)["pending"]["questions"][0]
    assert asked["run_id"] == run and asked["questions"][0]["question"] == QUESTION, asked
    # the card is the new agent's: not in Bip's conversation, not listed as Bip's
    assert timeline(bridge, bip)["pending"]["questions"] == [], "the new agent's question shows in Bip's conversation"
    waiting = bridge.get("/v1/approvals", headers=AUTH, params={"agent": bip}).json()
    assert waiting["questions"] == [], waiting
    waiting = bridge.get("/v1/approvals", headers=AUTH, params={"agent": forme}).json()
    assert [q["run_id"] for q in waiting["questions"]] == [run], waiting
    assert waiting["questions"][0]["session_id"] == fakes.hermes.started[run]["session_id"], waiting

    # the person answers the card
    answered = bridge.post("/v1/approve", headers=AUTH,
                           json={"agent": forme, "run_id": run, "request_id": "q-1", "answer": ANSWER})
    assert answered.status_code == 200, answered.text
    assert fakes.hermes.answers[-1]["agent"] == forme, fakes.hermes.answers
    gate.set()
    assert wait_until(lambda: timeline(bridge, forme)["pending"].get("run") is None, timeout=30), bridge.log_tail()
    time.sleep(1)

    # Bip's conversation: what it had before, nothing of the new agent's questions, answers or reply
    bip_after = timeline(bridge, bip)
    new_in_bip = [i for i in bip_after["items"] if i["id"] not in {j["id"] for j in bip_before["items"]}]
    leaked = [i for i in new_in_bip
              if any(w in (i.get("text") or "") for w in (QUESTION, ANSWER, REPLY, "Bienvenue Forme"))
              or i.get("kind") in ("question", "approval")]
    assert leaked == [], f"the new agent's exchange is in Bip's conversation: {leaked}"
    assert len(new_in_bip) <= 1, f"more than one line « J'ai créé Forme » in Bip's conversation: {new_in_bip}"
    assert bip_after["pending"]["questions"] == [] and bip_after["pending"].get("run") is None, bip_after["pending"]
    # the launch run went to the new agent's own main session, never to one of Bip's
    session = fakes.hermes.started[run]["session_id"]
    bip_sessions = {r["session_id"] for r in fakes.hermes.started.values() if r["agent"] == bip}
    assert session not in bip_sessions

    # the turn as Hermes keeps it in the new agent's session: Bip's brief (the run's input), the question asked with
    # clarify and its answer, then the agent's words to its person
    clarify = {"role": "assistant", "content": "", "tool_calls": [
        {"id": "c1", "function": {"name": "clarify", "arguments": json.dumps(
            {"questions": [{"question": QUESTION, "choices": ["Deux", "Trois", "Quatre"]}]}, ensure_ascii=False)}}]}
    result = {"role": "tool", "tool_call_id": "c1", "tool_name": "clarify",
              "content": json.dumps({"answers": [{"question": QUESTION, "answer": ANSWER}]}, ensure_ascii=False)}
    rows = [{"role": "user", "content": fakes.hermes.started[run]["input"]}, clarify, result,
            {"role": "assistant", "content": REPLY}]
    fakes.hermes.messages[(forme, session)] = rows
    fakes.hermes.sessions[forme][session].update(message_count=len(rows), last_active=time.time())

    def page():
        return timeline(bridge, forme)
    assert wait_until(lambda: REPLY in texts(page()), timeout=30), page()
    items = page()["items"]
    brief = next(i for i in items if "Bienvenue Forme" in (i.get("text") or ""))
    asked = next(i for i in items if i["kind"] == "tool" and i["tool"]["name"] == "clarify")
    reply = next(i for i in items if i.get("text") == REPLY)
    # Bip's brief is the start of the new agent's own conversation, not a request of another agent's: its first turn
    # (the question asked, the answer, its words to the person) lies in that conversation as any turn, never folded
    # into an « échange avec Bip » (threads/layout.rs `exchange`; Android ChatScreen's ExchangeChip, iPhone likewise)
    folded = {what: (item.get("layout") or {}) for what, item in
              (("the answered question", asked), ("the agent's first words", reply))
              if "exchange" in (item.get("layout") or {})}
    if (brief.get("layout") or {}).get("request"):
        folded["Bip's brief, as another agent's request"] = brief["layout"]
    assert folded == {}, f"the new agent's first turn folds into an exchange with Bip: {folded}"

