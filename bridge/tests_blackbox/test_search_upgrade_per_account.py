"""Upgrade two homes on one host. The port in the agent's old .env must never receive a search.

The migration, Rust CLI verification and chat run as real processes. Only service management,
the provider and the two search endpoints are substituted. In a private Linux user/network
namespace BIP_TEST_USERNS=1 runs the two homes and all their services under distinct UIDs.
"""
from __future__ import annotations

import multiprocessing
import os
import subprocess
import tempfile
import time
import tomllib
import traceback
from contextlib import ExitStack
from pathlib import Path

import httpx
import pytest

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


def _upgrade(home, number, pipe, cleanup):
    from bipinstall import drain, hermes, migrations, rustbridge, search, stack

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
    with profile.open("a") as out:
        out.write(f"\n{legacy}\n")
    base = f"http://127.0.0.1:{ports.bridge}"
    auth = {"Authorization": f"Bearer {inst.bridge_key}"}
    client = cleanup.enter_context(httpx.Client(base_url=base, headers=auth, timeout=8, trust_env=False))
    process = None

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
    patch.setattr(migrations, "rollback_rust_agent", lambda *args, **kw: None)
    patch.setattr(rustbridge, "cli", lambda _: _bridge_argv()[:-1])
    patch.setattr(rustbridge, "restart", restart)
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
