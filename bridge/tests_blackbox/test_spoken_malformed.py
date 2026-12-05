"""Alex 05/12 08:00 (iPhone, an agent's conversation): its first bubble showed, raw, « bip:sayJe regarde la vidéo et je
vous prépare la transcription… </bip:say> », then its message starting a background task. The model wrote its hidden
spoken version (spoken.rs, `<!--bip:say …-->`) in another form: no `<!--`, an XML-like close. The bridge takes out every
form models write, and a message that is only its spoken version shows its words: as its text, and as `spoken`.
Replayed here as it came: the conversation (the timeline), the run's events, a notification, the Boîte."""
import json

from bbkit.common import AUTH, boite_message, read_sse, sse
from bbkit.servers import wait_until
from test_notifications_journal import with_device

SENTENCE = ("Je regarde la vidéo et je vous prépare la transcription, le résumé et la vérification des chiffres — "
            "cela me prend quelques minutes.")
FIRST = f"bip:say{SENTENCE}</bip:say>"   # Alex's first bubble, as the model wrote it
SECOND = "C'est lancé en arrière-plan : je te préviens dès que la transcription est prête."
# a whole reply in that form (Alex's first bubble is a promise: alone at a turn's end it starts a continuation, go_on.rs)
TRAIN = "Le train de 9 h 12 part du quai 3, il est à l'heure."


def clean(value) -> bool:
    text = value if isinstance(value, str) else json.dumps(value, ensure_ascii=False)
    return "bip:" not in text.lower() and "</" not in text and "-->" not in text


def conversation():
    return [
        {"role": "user", "content": "Tu peux regarder cette vidéo et vérifier les chiffres ?"},
        {"role": "assistant", "content": FIRST, "tool_calls": [
            {"id": "call_1", "type": "function",
             "function": {"name": "web_extract", "arguments": "{\"urls\": [\"https://video.example/v\"]}"}}]},
        {"role": "tool", "content": "La vidéo dure 12 minutes.", "tool_call_id": "call_1"},
        {"role": "assistant", "content": SECOND},
    ]


def test_the_conversation_shows_the_sentence_as_text_and_spoken(bridges, fakes):
    fakes.hermes.v0225 = True
    fakes.hermes.add_session("api_main", conversation(), title="Bot Chat", last_active=10, started_at=1)
    bridge = bridges.new().start()
    main = bridge.get("/v1/threads/main", params={"agent": "wellness"}, headers=AUTH).json()
    items = bridge.get(f"/v1/threads/{main['id']}/timeline", headers=AUTH).json()["items"]
    replies = [i for i in items if i["kind"] == "message" and i.get("role") == "agent"]
    assert [r["text"] for r in replies] == [SENTENCE, SECOND], replies
    assert replies[0]["spoken"] == SENTENCE and "spoken" not in replies[1], replies
    assert clean([r["text"] for r in replies]) and clean(replies[0]["spoken"])


def test_a_runs_events_give_the_first_message_as_words_before_its_call(bridge, fakes):
    for n, step in enumerate([1, 4, 400]):
        run = f"run_m{n}"
        pieces = lambda text: [text[i:i + step] for i in range(0, len(text), step)]  # noqa: E731
        fakes.hermes.runs[run] = (
            [sse("message.delta", run_id=run, delta=p) for p in pieces(FIRST)]
            + [sse("tool.started", run_id=run, tool="web_extract", tool_call_id="call_1", preview="video.example"),
               sse("tool.completed", run_id=run, tool="web_extract", tool_call_id="call_1")]
            + [sse("message.delta", run_id=run, delta=p) for p in pieces(SECOND)]
            + [sse("run.completed", run_id=run, output=SECOND)])
        with bridge.stream("GET", f"/v1/runs/{run}/events?agent=wellness", headers=AUTH) as resp:
            assert resp.status_code == 200
            events = read_sse(resp)
        assert all(clean(data) for _, data in events), (step, events)
        call = next(i for i, (name, _) in enumerate(events) if name == "tool.started")
        said = ["".join(d.get("delta", "") for name, d in part if name == "message.delta")
                for part in (events[:call], events[call:])]
        assert said == [SENTENCE, SECOND], (step, events)
        name, end = events[-1]
        assert name == "run.completed" and end["output"] == SECOND and end.get("spoken") != SENTENCE, end


def test_a_reply_that_is_only_its_spoken_version_is_notified_and_kept_as_its_words(bridges, fakes):
    reply = f"bip:say{TRAIN}</bip:say>"
    fakes.hermes.v0225 = True
    fakes.hermes.add_session("api_main", [{"role": "user", "content": "Mon train ?"},
                                          {"role": "assistant", "content": reply}],
                             title="Bot Chat", last_active=10, started_at=1)
    bridge = with_device(bridges).start()
    fakes.hermes.runs["r1"] = [sse("run.completed", output=reply)]
    bridge.post("/v1/watch", headers=AUTH, json={"agent": "wellness", "run_id": "r1", "session_id": "api_main"})
    assert wait_until(lambda: fakes.apns.payloads())
    row = bridge.get(f"/v1/notifications/{fakes.apns.payloads()[0]['n']}", headers=AUTH).json()
    assert row["preview"].startswith("Le train de 9 h 12") and clean(row), row
    assert clean(fakes.apns.payloads())
    # a routine's report in the Boîte, only its spoken version: its words
    item = boite_message(bridge, fakes, f"<BIP:SAY>{TRAIN}</BIP:SAY>")
    assert item["text"] == TRAIN and clean(item), item
