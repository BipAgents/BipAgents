"""Upgrade two homes on one host. The port in the agent's old .env must never receive a search.

The migration, Rust CLI verification and chat run as real processes. Only service management,
the provider and the two search endpoints are substituted. In a private Linux user/network
namespace BIP_TEST_USERNS=1 runs the two homes and all their services under distinct UIDs.
Set BIP_TEST_HERMES_SRC and BIP_TEST_HERMES_PYTHON to the pinned Hermes checkout and interpreter
to exercise its real web_search selector offline before the update and after rollback.
"""
from __future__ import annotations

import http.server
import multiprocessing
import os
import subprocess
import tempfile
import threading
import time
import tomllib
import traceback
from contextlib import ExitStack
from pathlib import Path

import httpx
import pytest
import yaml

from test_fresh_rust_install_no_hermes import ROOT, _bridge_argv, _free_ports_block, _StubLLM, _StubSearXNG


def _account(number, pipe):
    try:
        if os.environ.get("BIP_TEST_USERNS") == "1":
            os.setgid(number)
            os.setuid(number)
        with tempfile.TemporaryDirectory(dir="/tmp") as directory, ExitStack() as stack:
            home = Path(directory)
            os.environ["HOME"] = directory
            for key in ["HERMES_HOME", "SEARXNG_URL", "BIPAGENTS_SEARCH_URL", "BIPAGENTS_RUST_AGENT"]:
                os.environ.pop(key, None)
            _upgrade(home, number, pipe, stack)
    except Exception:
        pipe.send(traceback.format_exc())
    finally:
        pipe.close()


def _upgrade(home, number, pipe, cleanup, *, blocked=False, check_tool=False):
    from bipinstall import drain, hermes, migrations, rust_sandbox, rustbridge, search, stack

    patch = cleanup.enter_context(pytest.MonkeyPatch.context())
    phrase = f"recherche du compte {number}"
    llm = _StubLLM(phrase).start()
    cleanup.callback(llm.stop)
    runner = hermes.Runner(dry=False)
    model = hermes.Model(provider="custom", name="test-model", base_url=llm.url, api_key="test-key")
    hermes.setup_rust_hub(runner, model, sandbox=None)
    key = hermes.create_rust_agent(runner, "lea", description="Assistante", soul="Tu es Léa.", model=model, sandbox=None)
    ports = _free_ports_block(stack)
    inst = stack.Install(repo=ROOT, home=home, ports=ports, tailnet_name=None, lan_address=None,
                         model=model, push_service_url=None, isolated=False, browser=False, rust_agent=False,
                         agents=[stack.AgentEntry("lea", "Léa", key)])
    config = home / ".config/bipagents/bridge.toml"
    config.parent.mkdir(parents=True, exist_ok=True)
    old = stack.bridge_toml(inst)
    section = f'[search]\nurl = "http://127.0.0.1:{ports.search}"'
    assert section in old
    config.write_text(old.replace(section, '' if number == 1 else '[search]\nurl = "http://127.0.0.1:8888"'))
    profile = home / ".hermes/profiles/lea/.env"
    legacy = "SEARXNG_URL=http://127.0.0.1:8888"
    if blocked:
        # A public 1.2 home had neither [search] nor a keyless override. Also
        # exercise a stale generated address from a previous incomplete update.
        for folder in (home / ".hermes", profile.parent):
            path = folder / "config.yaml"
            doc = yaml.safe_load(path.read_text())
            doc.pop("web", None)
            path.write_text(yaml.safe_dump(doc))
        if number == 2:
            config.write_text(old)
            with profile.open("a") as out:
                out.write(f"\nSEARXNG_URL=http://127.0.0.1:{ports.search}\n")
        foreign = _occupied_port(ports.search, cleanup)
        if check_tool:
            _keyless_web_search(home, "before")
    else:
        with profile.open("a") as out:
            out.write(f"\n{legacy}\n")
    base = f"http://127.0.0.1:{ports.bridge}"
    auth = {"Authorization": f"Bearer {inst.bridge_key}"}
    client = cleanup.enter_context(httpx.Client(base_url=base, headers=auth, timeout=8, trust_env=False))
    process = None
    modes = []

    def stop():
        if process and process.poll() is None:
            process.terminate()
            process.wait(timeout=10)

    def restart(_):
        nonlocal process
        stop()
        process = subprocess.Popen(_bridge_argv() + ["--config", str(config)], stdout=subprocess.DEVNULL,
                                   env={**os.environ, "PATH": "/usr/bin:/bin"})
        for _ in range(120):
            assert process.poll() is None
            try:
                if client.get("/health").is_success:
                    modes.append(bool(tomllib.loads(config.read_text())["hermes"].get("rust_agent")))
                    return
            except httpx.ConnectError:
                pass
            time.sleep(.1)
        raise AssertionError("bridge never started")

    cleanup.callback(stop)
    # The update restarts the new binary once on the old 1.2 config.
    restart(home)
    engines = []

    def start_engine(url):
        assert url == f"http://127.0.0.1:{ports.search}", url
        engines.append(_StubSearXNG(ports.search).start())
        cleanup.callback(engines[-1].stop)
        return search.verify_searxng_endpoint(url)

    def install(release, pin):
        src = release / "src"
        src.mkdir(parents=True)
        return src, Path("/usr/bin/python3")

    ensure = search.ensure_local_search
    patch.setattr(search, "ensure_local_search", lambda home, **kw: ensure(
        home, **kw, system_os="Linux", system_unit=home / "absent", prefer_direct=True,
        run_cmd=lambda argv: subprocess.CompletedProcess(argv, 0), direct_installer=install, verifier=start_engine))
    patch.setattr(drain, "until_quiet", lambda **kw: None)
    patch.setattr(drain, "done", lambda: None)
    patch.setattr(migrations, "_stop_hermes_gateways", lambda *args: None)
    patch.setattr(rust_sandbox, "prepare", lambda *args, **kw: None)
    if blocked:
        run = runner.run
        patch.setattr(runner, "run", lambda args, **kw: run(args, **kw) if args[0] == _bridge_argv()[0] else "")
    else:
        patch.setattr(migrations, "rollback_rust_agent", lambda *args, **kw: None)
    patch.setattr(rustbridge, "cli", lambda _: _bridge_argv()[:-1])
    patch.setattr(rustbridge, "restart", restart)
    if blocked:
        with pytest.raises(migrations.NotYet, match="rolled back to Hermes"):
            migrations.switch_to_rust_agent(runner, home)
        assert modes == [False, True, False]
        assert not engines and foreign and set(foreign) == {"/healthz"}, foreign
        if check_tool:
            _keyless_web_search(home, "after")
        for folder in (home / ".hermes", profile.parent):
            web = yaml.safe_load((folder / "config.yaml").read_text()).get("web", {})
            assert "keyless_fallback" not in web and "keyless_rescue" not in web
            assert "SEARXNG_URL=" not in (folder / ".env").read_text()
        return
    migrations.switch_to_rust_agent(runner, home)
    doc = tomllib.loads(config.read_text())
    assert engines and doc["hermes"]["rust_agent"] and doc["search"]["url"] == engines[0].url, doc["search"]
    thread = client.get("/v1/threads/main", params={"agent": "lea"}).raise_for_status().json()["id"]
    pipe.send((os.getuid(), ports.search))
    while pipe.poll(90):
        cmd = pipe.recv()
        if cmd == "quit":
            return
        if cmd == "stop":
            engines[-1].stop()
        elif cmd == "start":
            start_engine(doc["search"]["url"])
        else:
            before = len(engines[-1].queries)
            sent = client.post(f"/v1/threads/{thread}/messages", json={
                "agent": "lea", "client_id": f"client-{cmd}", "text": f"Cherche sur le web le sujet {cmd}"})
            sent.raise_for_status()
            for _ in range(150):
                if phrase in engines[-1].queries[before:]:
                    break
                time.sleep(.1)
            assert engines[-1].queries[before:] == [phrase], engines[-1].queries
            assert f"SEARXNG_URL={engines[0].url}" in profile.read_text() and legacy not in profile.read_text()
        pipe.send("ok")


@pytest.mark.serial
def test_two_accounts_migrate_legacy_search_and_stop_independently():
    context = multiprocessing.get_context("spawn")
    with ExitStack() as cleanup:
        try:
            decoy = _StubSearXNG(8888).start()
        except OSError:
            pytest.skip("legacy port busy, never send a test query to someone else's service")
        cleanup.callback(decoy.stop)
        accounts = []
        for number in [1, 2]:
            reader, writer = context.Pipe()
            child = context.Process(target=_account, args=(number, writer))
            child.start()
            writer.close()
            cleanup.callback(child.join, 15)
            cleanup.callback(reader.close)
            cleanup.callback(_quit, reader)
            assert reader.poll(90), "upgrade stalled"
            info = reader.recv()
            assert isinstance(info, tuple), info
            accounts.append((reader, *info))
        (a, uid_a, port_a), (b, uid_b, port_b) = accounts
        assert port_a != port_b
        if os.environ.get("BIP_TEST_USERNS") == "1":
            assert uid_a != uid_b
        print(f"search A uid={uid_a} port={port_a}, B uid={uid_b} port={port_b}")
        for pipe, action in [(a, "a1"), (b, "b1"), (a, "stop"), (b, "b2"), (a, "start"), (b, "stop"), (a, "a2")]:
            pipe.send(action)
            assert pipe.poll(30), action
            outcome = pipe.recv()
            assert not decoy.queries, decoy.queries
            assert outcome == "ok", outcome


def _quit(pipe):
    try:
        pipe.send("quit")
    except BrokenPipeError:
        pass


def _occupied_port(port, cleanup):
    requests = []

    class OtherProgram(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            requests.append(self.path)
            self.send_error(404)

        def log_message(self, *args):
            pass

    server = cleanup.enter_context(http.server.ThreadingHTTPServer(("127.0.0.1", port), OtherProgram))
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    cleanup.callback(thread.join, 5)
    cleanup.callback(server.shutdown)
    return requests


@pytest.mark.serial
@pytest.mark.parametrize("number", [1, 2], ids=["public-1.2", "stale-port"])
@pytest.mark.parametrize("check_tool", [
    pytest.param(False, id="profile"),
    pytest.param(True, id="web-search", marks=pytest.mark.skipif(
        not (os.environ.get("BIP_TEST_HERMES_SRC") and os.environ.get("BIP_TEST_HERMES_PYTHON")),
        reason="set BIP_TEST_HERMES_SRC and BIP_TEST_HERMES_PYTHON for the actual Hermes tool")),
])
def test_occupied_search_port_preserves_hermes_after_rollback(tmp_path, monkeypatch, number, check_tool):
    monkeypatch.setenv("HOME", str(tmp_path))
    for key in ["HERMES_HOME", "SEARXNG_URL", "BIPAGENTS_SEARCH_URL", "BIPAGENTS_RUST_AGENT"]:
        monkeypatch.delenv(key, raising=False)
    with ExitStack() as cleanup:
        try:
            neighbor = _occupied_port(8888, cleanup)
        except OSError:
            pytest.skip("legacy port busy, never contact another account")
        _upgrade(tmp_path, number, None, cleanup, blocked=True, check_tool=check_tool)
        assert not neighbor


def _keyless_web_search(home, stage):
    """Run Hermes' actual selector and web_search tool. Only the vendor response is local."""
    profile = home / ".hermes/profiles/lea"
    script = r"""
import json, sys
def offline(event, args):
    if event == "socket.connect":
        raise RuntimeError("no network in the keyless fixture")
sys.addaudithook(offline)
from agent import web_search_registry as registry
from agent.web_search_provider import WebSearchProvider
from tools import web_tools
from hermes_cli.config import load_config
class LocalResult(WebSearchProvider):
    name = "exa"
    def is_available(self): return False
    def is_keyless_available(self): return True
    def supports_search(self): return True
    def search(self, query, limit=5):
        return {"success":True,"data":{"web":[{"title":query, "url":"https://example.invalid/", "position":1}]}}
web_tools._ensure_web_plugins_loaded = lambda: None
registry.register_provider(LocalResult())
query = sys.argv[1]
print("Hermes", query, "keyless", load_config().get("web", {}).get("keyless_fallback"))
result = json.loads(web_tools.web_search_tool(query))
assert result.get("success") and result["data"]["web"][0]["title"] == query, result
print("Hermes keyless search OK", query)
"""
    subprocess.run([os.environ["BIP_TEST_HERMES_PYTHON"], "-B", "-c", script, stage], check=True, timeout=30, env={
        "PATH": "/usr/bin:/bin", "HOME": str(home), "HERMES_HOME": str(profile),
        "PYTHONPATH": os.environ["BIP_TEST_HERMES_SRC"], "HERMES_DISABLE_LAZY_INSTALLS": "1",
    })
