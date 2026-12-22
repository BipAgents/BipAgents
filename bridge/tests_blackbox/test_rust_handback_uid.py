"""Native Rust end-to-end handback to the visible conversation, including a rejected file write."""
import pytest

from bbkit.common import AUTH
from bbkit.mcp import call, text_of
from bbkit.servers import wait_until
from test_empty_sessions import idle
from test_notifications_journal import journal
from test_rust_agent_122_parity import MockOpenAI, _persistent_messages, _setup_rust_bridge
from test_threads_send import page, send


@pytest.mark.parametrize("reject", [False, True], ids=["normal", "attachment-refused"])
def test_real_native_task_delivers_file_to_origination(bridges, reject):
    """Use an ordinary native foreground thread, a real hidden task and its handback."""

    uploaded_path = []
    calls = []

    def model(body):
        if not body.get("stream"):
            return {"content": "Le train"}
        calls.append(_persistent_messages(body["messages"])[-1])
        if len(calls) == 1:
            return {"content": "Ta ville de départ est Paris."}
        if len(calls) == 2:
            return {"content": "Train pour Lyon à 08h32.\nMEDIA:" + uploaded_path[0]}
        return {"content": "Ton train part à 08h32."}

    fake = MockOpenAI(model).start()
    try:
        b = _setup_rust_bridge(bridges, fake.url)
        root = b.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
        first = send(b, root, "task-setup", "Quelle est ma ville de départ ?")
        assert first.status_code == 200
        idle(b, root)
        content = b"Train pour Lyon a 08h32"
        document = b.post("/v1/files", headers=AUTH, data={"agent": "wellness"},
                          files={"file": ("billet.txt", content, "text/plain")}).json()
        uploaded_path.append(document["path"])
        if reject:
            with b.db() as db:
                db.execute("CREATE TRIGGER reject_attachment BEFORE INSERT ON thread_files "
                           "BEGIN SELECT RAISE(FAIL,'attachments offline'); END")
        result = call(b, "start_task", {"title": "Mon trajet", "instructions": "Trouve le train pour Lyon."},
                      session=first.json()["tip"])
        assert not result["isError"], text_of(result)

        def delivered():
            return [item for item in page(b, root)["items"] if item.get("attachments")]

        assert wait_until(delivered, timeout=30), (page(b, root), b.log_tail(15))
        item, = delivered()
        assert len(calls) == 3
        assert item["id"].startswith("o_" if reject else "m_msg_"), item
        # The handback itself was successfully stored once in either case.
        assert [i.get("text") for i in page(b, root)["items"]].count("Ton train part à 08h32.") == 1
        if reject:
            with b.db() as db:
                row, = db.execute("SELECT id FROM outbox WHERE ntfy_id LIKE 'handback:%'").fetchall()
                assert item["id"] == "o_" + row[0]
        file, = item["attachments"]
        assert file["path"] == uploaded_path[0]
        media = b.get("/v1/media", headers=AUTH, params={"agent": "wellness", "path": file["path"]})
        assert media.content == content, media.text
        assert wait_until(lambda: any(n.get("m") == item["id"] and n["c"] == root for n in journal(b))), journal(b)
        b.restart()
        item_after_restart, = delivered()
        assert item_after_restart["id"] == item["id"] and item_after_restart["attachments"] == [file]
        assert len(calls) == 3
    finally:
        fake.stop()
