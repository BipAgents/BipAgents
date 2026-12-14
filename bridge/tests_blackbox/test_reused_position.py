"""A rewritten API history can reuse a cursor for a different message."""
import pytest

from test_threads_more import get, main_session


@pytest.mark.parametrize("edge", ["after", "before"])
def test_reused_position_resets_both_edges(bridges, fakes, edge):
    def rows(keys):
        return [{"role": "assistant", "message_uid": key, "content": key} for key in keys]

    main_session(fakes, rows("ABC"))
    bridge = bridges.new().start()

    def page(**params):
        return get(bridge, "/v1/threads/main/timeline", agent="wellness", **params)

    initial = page()
    held = initial["items"][-1]
    assert held["text"] == "C"
    main_session(fakes, rows("ACBD"))
    bridge.restart()  # clear only the source cache
    fresh = page()
    assert [i["text"] for i in fresh["items"]] == list("ACBD")
    assert held["cursor"] == fresh["items"][2]["cursor"]
    result = page(**{edge: held["cursor"]}, join_id=held["id"])
    assert result["reset"] and result["items"] == fresh["items"], (edge, result)
    joined = page(**{edge: held["cursor"]}, join_id=fresh["items"][2]["id"])
    assert not joined["reset"] and joined["joins"] == held["cursor"]
    assert joined == page(**{edge: held["cursor"]})  # older phones
