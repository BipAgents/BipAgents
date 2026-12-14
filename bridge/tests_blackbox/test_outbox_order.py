"""When display order and dates differ, keep Hermes order and respect each outbox item's last predecessor."""
from test_threads import get, texts
from test_threads_more import main_session


def test_outbox_after_last_preceding_item(bridges, fakes):
    main_session(fakes, [{"role": role, "content": text, "timestamp": at}
                         for role, text, at in [("user", "A", 10), ("assistant", "B", 40),
                                                ("user", "C", 20), ("assistant", "D", 50)]])
    bridge = bridges.new().start()
    get(bridge, "/v1/threads/main", agent="wellness")
    with bridge.db() as db:
        for text, at in [("X", 30), ("Y", 20), ("Z", 50), ("First", 1)]:
            db.execute("INSERT INTO outbox (id,agent,ntfy_id,title,text,created_at) VALUES (?,?,?,?,?,?)",
                       (text, "wellness", f"hermes-session:{text}", "Point", text, f"1970-01-01T00:00:{at:02}.000Z"))

    def page(**params):
        return get(bridge, "/v1/threads/main/timeline", agent="wellness", **params)

    rows = page()
    assert texts(rows) == ["First", "A", "B", "C", "Y", "X", "D", "Z"]
    cursor = rows["items"][3]["cursor"]
    assert texts(page(after=cursor)) == ["Y", "X", "D", "Z"]
    assert texts(page(before=cursor)) == ["First", "A", "B"]
