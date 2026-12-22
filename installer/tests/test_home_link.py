"""The local account command works without a guichet or an account session."""
import httpx

from bipinstall import __main__


def test_local_status_and_cut(tmp_path, monkeypatch, capsys):
    monkeypatch.setenv("HOME", str(tmp_path))
    path = tmp_path / ".config/bipagents/bridge.toml"
    path.parent.mkdir(parents=True)
    path.write_text('port = 8651\nbridge_key = "private"\n')
    methods = []

    def request(method, url, **kwargs):
        assert url == "http://127.0.0.1:8651/v1/device-keys/account"
        assert not kwargs["trust_env"]
        assert kwargs["headers"]["Authorization"] == "Bearer private"
        methods.append(method)
        return httpx.Response(200, request=httpx.Request(method, url),
                              json={"linked": method == "GET", "account": "a•••@example.com"})

    monkeypatch.setattr(httpx, "request", request)
    assert __main__.main(["home-link"]) == 0
    assert __main__.main(["home-link", "off"]) == 0
    assert methods == ["GET", "DELETE"]
    assert capsys.readouterr().out == "Linked to a•••@example.com\nQR only\n"


def test_a_damaged_link_says_how_to_remove_it(tmp_path, monkeypatch, capsys):
    monkeypatch.setenv("HOME", str(tmp_path))
    path = tmp_path / ".config/bipagents/bridge.toml"
    path.parent.mkdir(parents=True)
    path.write_text('port = 8651\nbridge_key = "private"\n')
    monkeypatch.setattr(httpx, "request", lambda method, url, **_: httpx.Response(
        200, request=httpx.Request(method, url), json={"linked": True, "account": None}))
    assert __main__.main(["home-link"]) == 0
    assert capsys.readouterr().out == "Linked, but its file is damaged. To remove it: bipagents home-link off\n"
