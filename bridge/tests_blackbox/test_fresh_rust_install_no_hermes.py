"""Release-battery black-box journey: fresh 1.3 Rust-only install WITHOUT Hermes CLI (Claude N1).

Builds a fresh home install using the installer's exact `setup_rust_hub` + `create_rust_agent` + `bridge_toml`
(with `rust_agent = true`, NO `[hermes] bin`, and NO `hermes` executable on disk or in PATH), boots a real
`bipbridge serve` binary against a local stub LLM + stub SearXNG, and verifies end-to-end:
1. `/health` (`engine_ready: true`) and `/v1/engine/probe` (`ok: true`, core builtin tools present).
2. A live chat turn using `web_search` succeeds with ZERO `"Recherche web"` tool-ask card.
3. Creating a new agent (`POST /v1/agents`) succeeds without `hermes`, and `/v1/engine/probe` stays `ok: true`.
4. Reading & updating settings (`GET` + `PATCH /v1/agents/{id}/settings`: enable toolset + update personality)
   succeeds (HTTP 200, not 500/502) and persists on disk.
5. Deleting the created agent (`DELETE /v1/agents/{id}`) succeeds and removes its profile folder.
"""
from __future__ import annotations

import http.server
import json
import os
import random
import shlex
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any
from urllib.parse import parse_qs, urlparse

import httpx

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "installer"))


def _free_ports_block(stack_mod):
    """Pick a 10-port block whose entire range (`base..base+9`) is free (never collides with stub servers)."""
    for _ in range(50):
        # A kernel may allocate ephemeral ports sequentially above 60000.
        base = random.randrange(10000, 60000, 10)
        socks = []
        ok = True
        try:
            for offset in range(10):
                s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
                s.bind(("127.0.0.1", base + offset))
                socks.append(s)
        except OSError:
            ok = False
        finally:
            for s in socks:
                s.close()
        if ok:
            return stack_mod.Ports(base)
    raise RuntimeError("could not find free 10-port block")


class _StubSearXNG:
    def __init__(self, port=0) -> None:
        self.queries: list[str] = []
        parent = self

        class _H(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                parsed = urlparse(self.path)
                if parsed.path == "/healthz":
                    self.send_response(200)
                    self.end_headers()
                    self.wfile.write(b"ok")
                    return
                if parsed.path != "/search" or "format=html" in parsed.query:
                    self.send_error(404)
                    return
                qs = parse_qs(parsed.query)
                q = (qs.get("q") or [""])[0]
                parent.queries.append(q)
                payload = json.dumps({
                    "results": [
                        {
                            "title": "Population de Lyon — INSEE",
                            "url": "https://www.insee.fr/fr/statistiques/lyon",
                            "content": "Lyon compte environ 522 250 habitants selon l'INSEE.",
                        }
                    ]
                }).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(payload)

        self._srv = http.server.ThreadingHTTPServer(("127.0.0.1", port), _H)
        self.url = f"http://127.0.0.1:{self._srv.server_address[1]}"
        self._thread = threading.Thread(target=self._srv.serve_forever, daemon=True)

    def start(self) -> "_StubSearXNG":
        self._thread.start()
        return self

    def stop(self) -> None:
        self._srv.shutdown()
        self._srv.server_close()


class _StubLLM:
    def __init__(self, query="population Lyon INSEE") -> None:
        self.calls: list[dict[str, Any]] = []
        parent = self

        class _H(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_POST(self):
                n = int(self.headers.get("Content-Length") or 0)
                body = json.loads(self.rfile.read(n).decode("utf-8"))
                parent.calls.append(body)
                body_s = json.dumps(body)
                if not body.get("stream") and "Give a very short conversation title" in body_s:
                    out = json.dumps({
                        "choices": [{"message": {"role": "assistant", "content": "Recherche Lyon"}, "finish_reason": "stop"}],
                        "usage": {"prompt_tokens": 10, "completion_tokens": 3},
                    }).encode()
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.end_headers()
                    self.wfile.write(out)
                    return

                tool_names = [t.get("function", {}).get("name") for t in (body.get("tools") or [])]
                messages = body.get("messages") or []
                last = max((i for i, m in enumerate(messages) if m.get("role") == "user"), default=-1)
                has_tool_result = any(m.get("role") == "tool" for m in messages[last + 1:])
                if not has_tool_result and "web_search" in tool_names:
                    tc = [{
                        "index": 0,
                        "id": "call_web_1",
                        "type": "function",
                        "function": {"name": "web_search", "arguments": json.dumps({"query": query})},
                    }]
                    chunks = [
                        {"choices": [{"index": 0, "delta": {"tool_calls": tc}, "finish_reason": "tool_calls"}]},
                        {"choices": [], "usage": {"prompt_tokens": 50, "completion_tokens": 10}},
                    ]
                else:
                    reply = "Lyon compte environ 522 250 habitants selon l'INSEE." if has_tool_result else "web_search absent"
                    chunks = [
                        {"choices": [{"index": 0, "delta": {"content": reply}, "finish_reason": "stop"}]},
                        {"choices": [], "usage": {"prompt_tokens": 60, "completion_tokens": 12}},
                    ]
                sse = "".join(f"data: {json.dumps(c)}\n\n" for c in chunks) + "data: [DONE]\n\n"
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                self.wfile.write(sse.encode("utf-8"))

        self._srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _H)
        self.url = f"http://127.0.0.1:{self._srv.server_address[1]}/v1"
        self._thread = threading.Thread(target=self._srv.serve_forever, daemon=True)

    def start(self) -> "_StubLLM":
        self._thread.start()
        return self

    def stop(self) -> None:
        self._srv.shutdown()
        self._srv.server_close()


def _bridge_argv() -> list[str]:
    override = os.environ.get("BRIDGE_CMD", "").strip()
    if override:
        return shlex.split(override)
    for cand in (
        ROOT / "bridge-rs" / "target" / "release" / "bipbridge",
        ROOT / "bridge-rs" / "target" / "debug" / "bipbridge",
    ):
        if cand.is_file():
            return [str(cand), "serve"]
    raise RuntimeError("bipbridge binary not found (set BRIDGE_CMD or build bridge-rs)")


def test_fresh_rust_install_without_hermes_end_to_end(tmp_path, monkeypatch):
    from bipinstall import hermes as inst_hermes
    from bipinstall import stack

    searx = _StubSearXNG().start()
    llm = _StubLLM().start()
    proc: subprocess.Popen[bytes] | None = None
    try:
        home = tmp_path / "fresh_home"
        home.mkdir()
        monkeypatch.setenv("HOME", str(home))
        monkeypatch.delenv("HERMES_HOME", raising=False)

        # Build the install using the EXACT installer fresh-Rust functions (NO Hermes installed anywhere!).
        model = inst_hermes.Model(
            provider="custom",
            name="test-model",
            base_url=llm.url,
            api_key="test-key",
        )
        runner = inst_hermes.Runner(dry=False)
        inst_hermes.setup_rust_hub(runner, model, sandbox=None)
        lea_key = inst_hermes.create_rust_agent(
            runner,
            "lea",
            description="Assistante du quotidien",
            soul="Tu es Léa, concise et précise.",
            model=model,
            sandbox=None,
        )

        # Find a free 10-port block for `stack.Ports` (bridge = base+3, hub = base+2, lan = base+4, search = base+6).
        ports = _free_ports_block(stack)
        inst = stack.Install(
            repo=ROOT,
            home=home,
            ports=ports,
            tailnet_name=None,
            lan_address=None,
            model=model,
            push_service_url=None,
            isolated=False,
            browser=False,
            rust_agent=True,
            agents=[stack.AgentEntry("lea", "Léa", lea_key)],
        )
        cfg_path = home / ".config" / "bipagents" / "bridge.toml"
        cfg_path.parent.mkdir(parents=True, exist_ok=True)
        from bipinstall import bridgeconf
        toml = stack.bridge_toml(inst)
        assert f'url = "http://127.0.0.1:{ports.search}"' in toml
        cfg_path.write_text(toml, encoding="utf-8")
        bridgeconf.set_search_url(cfg_path, searx.url)
        assert "bin =" not in toml
        assert not (home / ".local" / "bin" / "hermes").exists()

        # Boot real `bipbridge serve` with a stripped PATH (no `hermes` CLI reachable!).
        env = {
            **os.environ,
            "HOME": str(home),
            "PATH": "/usr/bin:/bin",
            "SEARXNG_URL": searx.url,
            "BIPAGENTS_SEARXNG_URL": searx.url,
        }
        proc = subprocess.Popen(
            _bridge_argv() + ["--config", str(cfg_path)],
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
        )
        base_url = f"http://127.0.0.1:{ports.bridge}"
        auth = {"Authorization": f"Bearer {inst.bridge_key}"}

        # Wait for `/health`
        deadline = time.time() + 20.0
        health_json: dict[str, Any] = {}
        while time.time() < deadline:
            assert proc.poll() is None, f"bridge exited early: {(proc.stdout.read() if proc.stdout else b'').decode('utf-8', 'replace')}"
            try:
                r = httpx.get(f"{base_url}/health", timeout=2.0)
                if r.status_code == 200:
                    health_json = r.json()
                    break
            except Exception:
                pass
            time.sleep(0.2)
        assert health_json.get("engine") == "rust", health_json
        assert health_json.get("engine_ready") is True, health_json

        # 1. `/v1/engine/probe` MUST succeed (`ok: true`, core builtin tools present on `lea`).
        probe = httpx.get(f"{base_url}/v1/engine/probe", headers=auth, timeout=10.0)
        assert probe.status_code == 200, probe.text
        assert probe.json().get("ok") is True, probe.json()

        # 2. Live chat turn with `web_search`: executes natively, ZERO tool-ask / approval card!
        main = httpx.get(f"{base_url}/v1/threads/main", params={"agent": "lea"}, headers=auth, timeout=10.0)
        assert main.status_code == 200, main.text
        main_id = main.json()["id"]

        send = httpx.post(
            f"{base_url}/v1/threads/{main_id}/messages",
            headers=auth,
            json={"agent": "lea", "client_id": "c-fresh-web-1", "text": "Cherche sur le web la population de Lyon selon l'INSEE."},
            timeout=15.0,
        )
        assert send.status_code in (200, 201, 202), send.text

        timeline_text = ""
        turn_deadline = time.time() + 20.0
        while time.time() < turn_deadline:
            approvals = httpx.get(f"{base_url}/v1/approvals", params={"agent": "lea"}, headers=auth, timeout=5.0)
            if approvals.status_code == 200:
                items = approvals.json().get("items") or approvals.json().get("approvals") or []
                assert not items, f"N1 violation: unexpected approval/tool card during web search: {items}"
            tl = httpx.get(f"{base_url}/v1/threads/main/timeline", params={"agent": "lea"}, headers=auth, timeout=5.0)
            if tl.status_code == 200:
                timeline_text = json.dumps(tl.json(), ensure_ascii=False)
                if "522 250" in timeline_text:
                    break
            time.sleep(0.25)
        assert "522 250" in timeline_text, f"expected INSEE search answer in timeline, got: {timeline_text!r}"
        assert searx.queries, "web_search must have hit local SearXNG"

        # 3. Create a new agent (`POST /v1/agents`) WITHOUT `hermes` CLI!
        created = httpx.post(
            f"{base_url}/v1/agents",
            headers=auth,
            json={"name": "Max", "kind": "tech", "lang": "fr"},
            timeout=20.0,
        )
        assert created.status_code in (200, 201), created.text
        new_id = created.json().get("id") or created.json().get("agent", {}).get("id")
        assert new_id, created.json()
        assert (home / ".hermes" / "profiles" / new_id / "config.yaml").is_file()

        # Probe stays green with the newly created agent!
        probe2 = httpx.get(f"{base_url}/v1/engine/probe", headers=auth, timeout=10.0)
        assert probe2.status_code == 200 and probe2.json().get("ok") is True, probe2.text

        # 4. Read & patch settings (`GET` + `PATCH /v1/agents/{id}/settings`: toolset + personality) -> HTTP 200!
        got_s = httpx.get(f"{base_url}/v1/agents/{new_id}/settings", headers=auth, timeout=10.0)
        assert got_s.status_code == 200, got_s.text
        patched = httpx.patch(
            f"{base_url}/v1/agents/{new_id}/settings",
            headers=auth,
            json={"toolsets": {"skills": True}, "soul": "Tu es Max, clair et rapide."},
            timeout=10.0,
        )
        assert patched.status_code == 200, patched.text
        assert "skills" in (home / ".hermes" / "profiles" / new_id / "config.yaml").read_text(encoding="utf-8")
        assert "clair et rapide" in (home / ".hermes" / "profiles" / new_id / "SOUL.md").read_text(encoding="utf-8")

        # 5. Delete the newly created agent (`DELETE /v1/agents/{id}`) WITHOUT `hermes` CLI!
        deleted = httpx.delete(f"{base_url}/v1/agents/{new_id}", headers=auth, timeout=15.0)
        assert deleted.status_code in (200, 204), deleted.text
        assert not (home / ".hermes" / "profiles" / new_id).exists()
    finally:
        if proc is not None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
        llm.stop()
        searx.stop()


def test_b1_offer_place_creates_native_agent_without_consuming_legacy_spare(tmp_path, monkeypatch):
    """A migrated Rust place can still have a 1.2 spare. Create directly without a Hermes gateway."""
    from bipinstall import hermes as inst_hermes
    from bipinstall import stack

    searx = _StubSearXNG().start()
    llm = _StubLLM().start()
    proc: subprocess.Popen[bytes] | None = None
    try:
        home = tmp_path / "offer_home"
        home.mkdir()
        monkeypatch.setenv("HOME", str(home))
        monkeypatch.delenv("HERMES_HOME", raising=False)

        model = inst_hermes.Model(
            provider="custom",
            name="test-model",
            base_url=llm.url,
            api_key="test-key",
        )
        runner = inst_hermes.Runner(dry=False)
        inst_hermes.setup_rust_hub(runner, model, sandbox=None)
        lea_key = inst_hermes.create_rust_agent(
            runner,
            "lea",
            description="Assistante",
            soul="Tu es Léa.",
            model=model,
            sandbox=None,
        )
        # Pre-seed a spare profile (identical to an offer place switched from 1.2 to 1.3 Rust).
        spare_id = "agent_b1cafe01"
        spare_key = inst_hermes.create_rust_agent(
            runner,
            spare_id,
            description="",
            soul="Spare",
            model=model,
            sandbox=None,
        )
        spare_dir = home / ".hermes" / "profiles" / spare_id
        (spare_dir / "profile.yaml").write_text(f"name: {spare_id}\n", encoding="utf-8")

        ports = _free_ports_block(stack)
        inst = stack.Install(
            repo=ROOT,
            home=home,
            ports=ports,
            tailnet_name=None,
            lan_address=None,
            model=model,
            push_service_url=None,
            isolated=False,
            browser=False,
            cloud=True,
            rust_agent=True,
            agents=[stack.AgentEntry("lea", "Léa", lea_key)],
        )
        cfg_dir = home / ".config" / "bipagents"
        cfg_dir.mkdir(parents=True, exist_ok=True)
        cfg_path = cfg_dir / "bridge.toml"
        toml = (
            stack.bridge_toml(inst)
            + f'\n[place]\nspare_agents = 1\n\n[search]\nurl = "{searx.url}"\nbackend = "searxng"\n'
        )
        cfg_path.write_text(toml, encoding="utf-8")
        # Write `spare-agents.json` beside `bridge.toml` (where `agent_pool.rs` reads spares).
        (cfg_dir / "spare-agents.json").write_text(
            json.dumps([{"id": spare_id, "key": spare_key, "sandboxed": False}]),
            encoding="utf-8",
        )

        inventory = cfg_dir / "spare-agents.json"
        previous_pool = inventory.read_bytes()

        def spare_contents():
            return {p.relative_to(spare_dir): p.read_bytes() for p in spare_dir.rglob("*") if p.is_file()}

        previous_profile = spare_contents()
        env = {
            **os.environ,
            "HOME": str(home),
            "PATH": "/usr/bin:/bin",
            "SEARXNG_URL": searx.url,
            "BIPAGENTS_SEARXNG_URL": searx.url,
        }
        proc = subprocess.Popen(
            _bridge_argv() + ["--config", str(cfg_path)],
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
        )
        base_url = f"http://127.0.0.1:{ports.bridge}"
        auth = {"Authorization": f"Bearer {inst.bridge_key}"}

        deadline = time.time() + 20.0
        while time.time() < deadline:
            assert proc.poll() is None, f"bridge exited early: {(proc.stdout.read() if proc.stdout else b'').decode('utf-8', 'replace')}"
            try:
                if httpx.get(f"{base_url}/health", timeout=2.0).status_code == 200:
                    break
            except Exception:
                pass
            time.sleep(0.2)

        # The new profile must already be usable when the request returns.
        t0 = time.monotonic()
        created = httpx.post(
            f"{base_url}/v1/agents",
            headers=auth,
            json={"name": "Max", "kind": "finance", "lang": "fr"},
            timeout=10.0,
        )
        elapsed = time.monotonic() - t0
        assert created.status_code in (200, 201), f"expected 200/201, got {created.status_code}: {created.text}"
        assert elapsed < 5.0, f"native creation took {elapsed:.2f}s"
        body = created.json()
        new_id = body.get("id") or body.get("agent", {}).get("id")
        assert new_id == "max", "expected a new native profile"

        # Agent MUST immediately appear in `/v1/agents` and have an initialized `state.db`.
        listed = httpx.get(f"{base_url}/v1/agents", headers=auth, timeout=5.0)
        assert listed.status_code == 200, listed.text
        ids = [a.get("id") or a.get("name") for a in (listed.json().get("agents") or listed.json())]
        assert ids.count(new_id) == 1
        assert spare_id not in ids
        assert (spare_dir.parent / new_id / "state.db").is_file()
        assert spare_contents() == previous_profile
        assert inventory.read_bytes() == previous_pool
    finally:
        if proc is not None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
        llm.stop()
        searx.stop()
