"""Loss of the journal between the answer commit and its notification, with a real process restart."""
from bbkit.common import AUTH
from bbkit.servers import wait_until
from test_empty_sessions import idle
from test_notifications_journal import journal
from test_rust_agent_122_parity import MockOpenAI, _setup_rust_bridge
from test_threads_send import page, send


def test_native_replies_are_delivered_once_after_a_real_restart(bridges):
    answer = "La réunion est prévue le jeudi à 14 h."
    fake = MockOpenAI(lambda _: {"content": answer}).start()
    try:
        bridge = _setup_rust_bridge(bridges, fake.url)
        thread = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "wellness"}).json()["id"]
        with bridge.db() as db:
            db.execute("CREATE TRIGGER reject_notice BEFORE INSERT ON notifications WHEN NEW.type='reply' "
                       "BEGIN SELECT RAISE(FAIL,'journal offline'); END")
        requests = [("uid-retry-1", "La première réunion ?"), ("uid-retry-2", "Et la deuxième ?")]
        expected = {}
        for client, prompt in requests:
            sent = send(bridge, thread, client, prompt)
            assert sent.status_code == 200, sent.text
            idle(bridge, thread)
            item = page(bridge, thread)["items"][-1]
            assert item["role"] == "agent" and item["text"] == answer
            expected[sent.json()["run_id"]] = item["id"]
        assert len(set(expected.values())) == 2
        assert wait_until(lambda: bridge.logged("notification not journaled"))
        bridge.stop()
        with bridge.db() as db:
            assert db.execute("SELECT COUNT(*) FROM notifications WHERE type='reply'").fetchone()[0] == 0
            db.execute("DROP TRIGGER reject_notice")
        before = sum(bool(call.get("stream")) for call in fake.calls)
        assert before == 2
        for _ in range(2):
            bridge.restart()
            assert wait_until(lambda: len(journal(bridge)) == 2), bridge.log_tail()
            rows = [bridge.get(f"/v1/notifications/{n['id']}", headers=AUTH).json() for n in journal(bridge)]
            assert {row["ref"]: row["m"] for row in rows} == expected
            assert all(row["c"] == thread for row in rows)
            for client, prompt in requests:
                assert send(bridge, thread, client, prompt).json()["state"] == "known"
            idle(bridge, thread)
            assert [i["id"] for i in page(bridge, thread)["items"] if i.get("role") == "agent"] == list(expected.values())
            assert sum(bool(call.get("stream")) for call in fake.calls) == before
    finally:
        fake.stop()
