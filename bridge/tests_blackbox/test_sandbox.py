"""The agents' sandboxes isolated (bridge-rs/src/sandbox.rs, `[sandbox] isolate = "on"` since these tests run where
`auto` would leave them as they are): no folder of this machine mounted, the uploads copied into a podman volume, the
shared folders in podman volumes of their own (shares.rs) and through the file tools (`/v1/agent-tools/files`) with
their permission checks, the registries-only network, and the way back (`isolate = "off"`). podman is the fake one:
its volumes are folders of the test."""
import base64
import hashlib
import ipaddress
import json
import os
import socket
import subprocess
import sys
import threading
import time
import tomllib
from pathlib import Path

import yaml

from bbkit.common import AUTH, answered as decisions
from bbkit.mcp import not_done
from bbkit.servers import free_port, wait_until
from conftest import managed_install, profile, wait_registered

FILES_PATH = "/v1/agent-tools/files"
TOKENS = {"vie": "vie-token-0123456789abcdefghijklmnop", "wellness": "wellness-token-0123456789abcdefghij",
          "budget": "budget-token-0123456789abcdefghijklm"}


def isolated(bridges, fakes, agents=("vie", "wellness"), proxy_ok=True):
    """`agents` run their tools in Hermes' docker sandbox, with their uploads; vie mounts photos of the person's and
    still has the mounts an earlier bridge set."""
    bridge = bridges.new()
    bridge.config["agents"].pop("Wellness", None)
    bridge.config["sandbox"]["isolate"] = "on"
    hub = managed_install(bridge, fakes, agents=agents, isolated=True)
    root = bridge.state_dir / "shares"
    volumes = {}
    for name in agents:
        folder = profile(hub, name)
        uploads = folder / "uploads"
        (uploads / "2026-10").mkdir(parents=True)
        (uploads / "2026-10" / "0123456789ab-facture.pdf").write_bytes(b"%PDF facture")
        bridge.config["agents"][name]["upload_dir_host"] = str(uploads)
        bridge.config["agents"][name]["upload_dir_container"] = str(uploads)
        mounts = [f"{uploads}:/fichiers:ro,z", f"{root}/{name}:/partage:z"]
        if name == "vie":
            mounts = ["/home/x/photos:/photos:ro"] + mounts + [f"{root}/wellness:/lecture/wellness:ro,z"]
        (folder / "config.yaml").write_text(yaml.safe_dump({"terminal": {"backend": "docker", "docker_volumes": mounts}}))
        for kind in ("files", "envoi", "share"):
            volume = bridge.root / "volumes" / f"{kind}-{name}"
            volume.mkdir(parents=True)
            volumes[(kind, name)] = volume
            bridge.commands.rule("podman", ["volume", "inspect", "--format", "{{.Mountpoint}}",
                                            f"bipagents-{kind}-{name}"], stdout=f"{volume}\n")
    bridge.commands.rule("podman", ["network", "exists"], exit=1)
    if not proxy_ok:
        bridge.commands.rule("podman", ["run"], exit=125, stderr="Error: image not known")
    return bridge, hub, volumes


def linked(bridge):
    """Vie reads what Wellness shares (the person's link, already there)."""
    bridge.state_dir.mkdir(parents=True, exist_ok=True)
    (bridge.state_dir / "shares.json").write_text(json.dumps({"reads": [["vie", "wellness"]]}) + "\n")


def terminal(hub, name):
    """The profile's terminal settings, read whole: the fake `hermes` rewrites the file in place, and the bridge's
    other start-up work (its tools, its soul) may be writing it at that moment."""
    for _ in range(400):    # 20 s: a loaded CI runner starts the bridge slower than a laptop
        data = yaml.safe_load((hub / "profiles" / name / "config.yaml").read_text())
        if isinstance(data, dict) and "mcp_servers" in data:
            return data.get("terminal", {})
        time.sleep(0.05)
    raise AssertionError(f"{name}'s config.yaml never read whole")


CODE_KEYS = ["execute_code", "script execution via -e/-c flag", "script execution via heredoc",
             "shell command via -c/-lc flag"]


def allowlist(hub, name):
    """The profile's `command_allowlist` (Hermes' permanent approvals), or None while the file is being rewritten."""
    try:
        data = yaml.safe_load((hub / "profiles" / name / "config.yaml").read_text())
    except (OSError, yaml.YAMLError):
        return None
    return data.get("command_allowlist", []) if isinstance(data, dict) else None


def give_tokens(bridge, names):
    import hashlib
    path = bridge.state_dir / "agent-tools.json"
    tokens = json.loads(path.read_text())["tokens"] if path.exists() else {}
    for name in names:
        tokens[name] = hashlib.sha256(TOKENS[name].encode()).hexdigest()
    path.write_text(json.dumps({"tokens": tokens}, indent=1) + "\n")


def rpc(bridge, who, method, params=None):
    body = {"jsonrpc": "2.0", "id": 1, "method": method, "params": params or {}}
    return bridge.post(FILES_PATH, json=body, headers={"Authorization": f"Bearer {TOKENS[who]}"})


def call(bridge, who, name, **arguments):
    result = rpc(bridge, who, "tools/call", {"name": name, "arguments": arguments}).json()["result"]
    return result["content"][0]["text"], not_done(result)


def started(bridge, hub, names):
    bridge.start()
    wait_registered(bridge, list(names))
    assert wait_until(lambda: all("bipagents-envoi-" + n + ":/envoi" in terminal(hub, n).get("docker_volumes", [])
                                  for n in names), timeout=15)
    assert wait_until(lambda: all(tomllib.loads(bridge.toml_text())["agents"][n].get("upload_dir_container") == "/fichiers"
                                  for n in names), timeout=10)
    assert wait_until(lambda: all(
        n in json.loads((bridge.state_dir / "sandbox.json").read_text()).get("agents", {}) for n in names), timeout=10)


def test_an_isolated_sandbox_mounts_no_folder_and_reaches_only_the_registries(bridges, fakes):
    bridge, hub, volumes = isolated(bridges, fakes)
    started(bridge, hub, ["vie", "wellness"])
    vie = terminal(hub, "vie")
    # The person's own mount stays (Hermes keeps asking because of it); the bridge's folders are gone. (1.2: the
    # person's own agents read each other's shared folder by default, « Isoler » aside: named volumes too.)
    # (2/12: what each reads is in its holder, shares.rs: never listed in its profile)
    assert wait_until(lambda: terminal(hub, "vie")["docker_volumes"] == [
        "/home/x/photos:/photos:ro", "bipagents-files-vie:/fichiers:ro", "bipagents-envoi-vie:/envoi",
        "bipagents-share-vie:/partage"], timeout=15), terminal(hub, "vie")
    vie = terminal(hub, "vie")
    assert terminal(hub, "wellness")["docker_volumes"] == ["bipagents-files-wellness:/fichiers:ro",
                                                           "bipagents-envoi-wellness:/envoi",
                                                           "bipagents-share-wellness:/partage"]
    assert holder_of(bridge, "vie") == ["bipagents-share-wellness:/lecture/wellness:ro"]
    assert holder_of(bridge, "wellness") == ["bipagents-share-vie:/lecture/vie:ro"]
    assert vie["docker_extra_args"][:2] == ["--network=bipagents-sandbox", "--dns=127.0.0.1"]
    assert len(vie["docker_extra_args"]) == 3 and vie["docker_extra_args"][2].startswith("--volumes-from=bipagents-lecture-")
    assert vie.get("docker_network", True) is True     # Hermes' default: not written
    # The code it writes runs without asking (Hermes' own permanent approvals), its risky commands still ask.
    assert wait_until(lambda: allowlist(hub, "vie") == CODE_KEYS and allowlist(hub, "wellness") == CODE_KEYS, timeout=10)
    # The proxy knows each sandbox by its address (22/11, enquete-antibot): no credentials in its environment, which
    # its commands and scripts read (`env`); the agent's entry on the proxy all the same (sandbox_sites.rs).
    sites = json.loads((bridge.state_dir / "sandbox-sites.json").read_text())["agents"]
    token = sites["vie"]["token"]
    assert len(token) >= 24 and token != sites["wellness"]["token"]
    proxy = "http://10.233.80.2:3128"
    assert vie["docker_env"]["HTTPS_PROXY"] == proxy == vie["docker_env"]["https_proxy"]
    assert vie["docker_env"]["npm_config_https_proxy"] == proxy == vie["docker_env"]["HTTP_PROXY"]
    assert not any("@" in str(v) or token in str(v) for v in vie["docker_env"].values()), vie["docker_env"]
    assert oct(os.stat(bridge.state_dir / "sandbox-sites.json").st_mode & 0o777) == "0o600"
    policy = json.loads((bridge.state_dir / "sandbox-proxy" / "policy" / "sites.json").read_text())
    # reading open to every agent, sending guarded: no site validated yet, the guard's limits; a self-install has
    # neither the download cap nor the connections' limit, nor a share of the processors
    assert policy["agents"]["vie"] == {"key": hashlib.sha256(token.encode()).hexdigest(), "hosts": []}
    assert policy["limits"] == {"send_site_hour": 65536, "send_day": 262144, "download_day": 0,
                                "connections_minute": 0}
    assert policy["browsers"] == {}
    assert not any(a.startswith("--cpus") for a in vie["docker_extra_args"])
    assert not (bridge.state_dir / "sandbox-proxy" / "policy" / "blocklist.txt").exists()
    assert token not in json.dumps(policy) and token not in bridge.log_tail(20000)
    assert vie["docker_env"]["NO_PROXY"] == "localhost,127.0.0.1"
    podman = bridge.commands.of("podman")
    assert ["network", "create", "--internal", "--disable-dns", "--subnet", "10.233.80.0/24", "bipagents-sandbox"] in podman
    run = next(args for args in podman if args[:1] == ["run"])
    assert run[run.index("--name") + 1] == "bipagents-egress" and "--replace" in run
    assert "bipagents-sandbox:ip=10.233.80.2" in run and "podman" in run and "--read-only" in run
    allow = next(a for a in run if a.startswith("BIP_ALLOW="))
    assert "pypi.org" in allow and "files.pythonhosted.org" in allow and "registry.npmjs.org" in allow
    assert "github.com" not in allow
    assert run[run.index("--entrypoint") + 1] == "python3" and "docker.io/nousresearch/hermes-sandbox:desktop" in run
    assert run[run.index("--user") + 1] == "0:0"
    # its own resolv.conf: this machine's resolvers, never a loopback stub nor the internal networks' (aibox 2026-10-28)
    resolv = bridge.state_dir / "sandbox-proxy" / "resolv.conf"
    if resolv.exists():
        assert f"{resolv}:/etc/resolv.conf:ro,z" in run
        servers = [line.split()[1] for line in resolv.read_text().splitlines() if line.startswith("nameserver")]
        assert servers and all(not ipaddress.ip_address(s.split("%")[0]).is_loopback for s in servers)
    assert not any(a.startswith("--dns=") for a in run)
    assert f"{bridge.state_dir}/sandbox-proxy/policy:/bip/policy:ro,z" in run
    assert f"{bridge.state_dir}/sandbox-proxy/reports:/bip/reports:z" in run
    assert "BIP_POLICY=/bip/policy/sites.json" in run and "BIP_REPORTS=/bip/reports/sends.jsonl" in run
    assert "BIP_USAGE=/bip/reports/usage.json" in run and "BIP_BLOCKLIST=/bip/policy/blocklist.txt" in run
    assert "BIP_SANDBOXES=10.233.80.2" in run
    assert not any("bipagents-browsers" in a for a in run)              # no visible browser on this install
    assert sum(1 for args in podman if args[:1] == ["run"]) == 1       # the network set up once for both agents
    # The uploads are copied into the volume, at the same paths as before.
    assert (volumes[("files", "vie")] / "2026-10" / "0123456789ab-facture.pdf").read_bytes() == b"%PDF facture"
    sent = bridge.post("/v1/files", headers=AUTH, data={"agent": "vie"}, files={"file": ("b.txt", b"hello", "text/plain")})
    path = sent.json()["path"]
    assert path.startswith("/fichiers/")
    assert (volumes[("files", "vie")] / path.removeprefix("/fichiers/")).read_bytes() == b"hello"
    assert oct(os.stat(volumes[("files", "vie")] / path.removeprefix("/fichiers/")).st_mode & 0o777) == "0o644"
    # The file tools: a second MCP entry, « untrusted » (the person approves writes), the same token.
    servers = yaml.safe_load((hub / "profiles" / "vie" / "config.yaml").read_text())["mcp_servers"]
    assert servers["bipagents_files"]["trust"] == "untrusted"
    assert servers["bipagents_files"]["url"].split("?")[0].endswith(FILES_PATH)
    assert servers["bipagents_files"]["headers"] == servers["bipagents"]["headers"]
    state = json.loads((bridge.state_dir / "sandbox.json").read_text())
    assert state["agents"]["vie"] == {"files": str(volumes[("files", "vie")]), "outbox": str(volumes[("envoi", "vie")])}
    assert wait_until(lambda: "sandbox isolated" in bridge.log_tail(2000), timeout=10)
    # Started again: nothing to change, nothing rewritten.
    bridge.stop()
    bridge.commands.clear()
    bridge.start()
    assert wait_until(lambda: sum(a[:2] == ["volume", "inspect"] for a in bridge.commands.of("podman")) >= 4, timeout=10)
    time.sleep(1)
    assert not any("terminal." in " ".join(a) for a in bridge.commands.of("hermes"))


def test_a_profile_without_a_sandbox_of_its_own_gets_the_hubs(bridges, fakes):
    """Hermes gives each profile of its gateway its own terminal settings over Hermes' defaults (`local`), never the
    hub's (tools/terminal_scope.py): Wellness, moved in by hand, wrote its files on this machine while the bridge sent
    it to /workspace (« Failed to write file: Permission denied: /workspace », 11/11). The bridge writes the hub's
    sandbox into such a profile, once; a profile that sets its own is left as it is."""
    bridge, hub, _ = isolated(bridges, fakes)
    (hub / "config.yaml").write_text(yaml.safe_dump({"terminal": {"backend": "docker"}}))
    folder = profile(hub, "wellness")
    data = yaml.safe_load((folder / "config.yaml").read_text())
    del data["terminal"]["backend"]
    (folder / "config.yaml").write_text(yaml.safe_dump(data))
    started(bridge, hub, ["vie", "wellness"])
    assert terminal(hub, "wellness")["backend"] == "docker"
    sets = [e for e in bridge.commands.entries("hermes") if "terminal.backend" in e["argv"]]
    assert [e["argv"] for e in sets] == [["-p", "wellness", "config", "set", "terminal.backend", "docker"]]
    assert sets[0]["hermes_home"] == str(hub)
    assert wait_until(lambda: "now in the hub's sandbox" in bridge.log_tail(2000), timeout=10)
    # started again: its own now, nothing written
    bridge.stop()
    bridge.commands.clear()
    bridge.start()
    assert wait_until(lambda: sum(a[:2] == ["volume", "inspect"] for a in bridge.commands.of("podman")) == 4, timeout=10)
    time.sleep(1)
    assert not any("terminal.backend" in a for a in bridge.commands.of("hermes"))


def test_an_existing_hermes_keeps_its_profiles_terminals(bridges, fakes):
    """A Hermes the person brought (installer/bipinstall/existing.py: « no terminal is touched »; Alex 12/11, « mains
    propres »): its profiles stay as they made them, sandbox mounts, network and backend included; only the bridge's
    tools' entry is added."""
    bridge, hub, _ = isolated(bridges, fakes)
    (bridge.root / "existing-hermes.json").write_text(json.dumps({"preexisting": True, "gateway": "service"}))
    (hub / "config.yaml").write_text(yaml.safe_dump({"terminal": {"backend": "docker"}}))
    folder = profile(hub, "wellness")
    data = yaml.safe_load((folder / "config.yaml").read_text())
    del data["terminal"]["backend"]
    (folder / "config.yaml").write_text(yaml.safe_dump(data))
    theirs = {name: yaml.safe_load((profile(hub, name) / "config.yaml").read_text()) for name in ("vie", "wellness")}
    (folder / "SOUL.md").write_text("Tu es Wellness, à ma façon.\n")
    bridge.start()
    wait_registered(bridge, ["vie", "wellness"])
    time.sleep(2)
    for name, before in theirs.items():
        now = yaml.safe_load((profile(hub, name) / "config.yaml").read_text())
        assert set(now.pop("mcp_servers", {})) <= {"bipagents"}, name
        assert now == before, name
    assert "backend" not in terminal(hub, "wellness")
    assert not any("terminal." in " ".join(a) for a in bridge.commands.of("hermes"))
    assert (folder / "SOUL.md").read_text() == "Tu es Wellness, à ma façon.\n"   # no block, no language rule
    assert not (folder / "bipagents-settings.json").exists()
    assert not (folder / "skills" / "docs-styles").exists() and not (folder / "skills" / "slides-styles").exists()


def test_without_the_registries_proxy_the_sandbox_gets_no_network_at_all(bridges, fakes):
    bridge, hub, _ = isolated(bridges, fakes, agents=("vie",), proxy_ok=False)
    started(bridge, hub, ["vie"])
    vie = terminal(hub, "vie")
    assert vie["docker_network"] is False
    # no network argument; what it reads, from its holder (2/12, shares.rs)
    assert [a for a in vie.get("docker_extra_args", []) if not a.startswith("--volumes-from=bipagents-lecture-")] == []
    assert not any(k.lower().endswith("proxy") for k in vie.get("docker_env", {}))
    assert vie["docker_volumes"][-3:] == ["bipagents-files-vie:/fichiers:ro", "bipagents-envoi-vie:/envoi",
                                          "bipagents-share-vie:/partage"]
    assert wait_until(lambda: "sandboxes without network" in bridge.log_tail(2000), timeout=10)


def test_a_proxy_left_half_stopped_by_the_last_stop_is_removed_and_started_again(bridges, fakes):
    """The proxy's monitor dies with a bridge stop that times out; `--replace` then fails at the next start (lab
    2026-10-29). The bridge removes it and starts it again at once: the sandboxes keep their network."""
    bridge, hub, _ = isolated(bridges, fakes, agents=("vie",))
    bridge.commands.rule("podman", ["run", "-d", "--replace", "--name", "bipagents-egress"], exit=125, times=1,
                         stderr="Error: replacing container 70232002 as it could not be stopped: conmon exited prematurely")
    started(bridge, hub, ["vie"])
    assert wait_until(lambda: terminal(hub, "vie").get("docker_env", {}).get("HTTPS_PROXY", "").endswith(":3128"),
                      timeout=15), bridge.log_tail(3000)
    calls = [a for a in bridge.commands.of("podman") if a[:1] in (["run"], ["rm"])]
    runs = [i for i, a in enumerate(calls) if a[:5] == ["run", "-d", "--replace", "--name", "bipagents-egress"]]
    assert len(runs) == 2 and calls[runs[0] + 1] == ["rm", "-f", "--ignore", "bipagents-egress"], calls
    assert "sandboxes without network" not in bridge.log_tail(4000)


def test_a_bridge_restart_keeps_the_proxy_started_out_of_its_unit(bridges, fakes):
    """As a systemd service (a place), the proxy starts in a scope of its own: a bridge stop no longer signals its
    monitor, whose restart died half-done after a wave (lab 2026-11-12: sandboxes without network). The next bridge
    finds it running, started the same way, and keeps it: no connection of a sandbox cut."""
    bridge, hub, _ = isolated(bridges, fakes, agents=("vie",))
    bridge.env_extra["INVOCATION_ID"] = "0123456789abcdef0123456789abcdef"
    started(bridge, hub, ["vie"])
    scoped = [a for a in bridge.commands.of("systemd-run") if "bipagents-egress" in a]
    assert len(scoped) == 1, bridge.commands.of("systemd-run")
    assert scoped[0][:4] == ["--user", "--scope", "--quiet", "--collect"]
    run = scoped[0][scoped[0].index("run"):]
    assert run[:5] == ["run", "-d", "--replace", "--name", "bipagents-egress"]
    assert not any(a[:1] == ["run"] and "bipagents-egress" in a for a in bridge.commands.of("podman")), "never in the unit"
    spec = next(a for a in run if a.startswith("bipagents.spec=")).split("=", 1)[1]
    # running, started the same way, its monitor alive (this test's process stands for it)
    bridge.commands.rule("podman", ["container", "inspect", "--format"], stdout=f"true {os.getpid()} {spec}\n")
    bridge.commands.clear()
    bridge.restart()
    assert wait_until(lambda: "registries' proxy kept" in bridge.log_tail(3000), timeout=15), bridge.log_tail(3000)
    assert not [a for a in bridge.commands.of("systemd-run") if "bipagents-egress" in a]
    assert not any(a[:1] in (["run"], ["rm"]) and "bipagents-egress" in a for a in bridge.commands.of("podman"))
    assert wait_until(lambda: terminal(hub, "vie").get("docker_env", {}).get("HTTPS_PROXY", "").endswith(":3128"),
                      timeout=15)
    assert "sandboxes without network" not in bridge.log_tail(4000)


def test_the_shared_folders_are_volumes_and_the_file_tools_follow_the_links(bridges, fakes):
    """1.2 (« Isoler », rules.rs): the person's own agents read each other's shared folder by default (`/v1/agent-shares`
    is gone); an isolated agent reads none and none reads it (here Budget, then Vie)."""
    bridge, hub, volumes = isolated(bridges, fakes, agents=("vie", "wellness", "budget"))
    started(bridge, hub, ["vie", "wellness", "budget"])
    assert bridge.get("/v1/agent-shares", headers=AUTH).status_code == 404
    bridge.commands.clear()
    isolate = bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": "budget", "on": True})
    assert isolate.status_code == 200, isolate.text
    # Named volumes (the sandbox stays isolated): Wellness writes in /partage, Vie reads it at /lecture/wellness (and
    # the other way round).
    # (2/12: what each reads is in its holder, shares.rs; its own folder always mounted, read by nobody when set apart)
    assert wait_until(lambda: holder_of(bridge, "wellness") == ["bipagents-share-vie:/lecture/vie:ro"], timeout=15), \
        holder_of(bridge, "wellness")
    assert wait_until(lambda: holder_of(bridge, "vie") == ["bipagents-share-wellness:/lecture/wellness:ro"], timeout=15)
    assert terminal(hub, "wellness")["docker_volumes"] == [
        "bipagents-files-wellness:/fichiers:ro", "bipagents-envoi-wellness:/envoi", "bipagents-share-wellness:/partage"]
    assert terminal(hub, "vie")["docker_volumes"] == ["/home/x/photos:/photos:ro", "bipagents-files-vie:/fichiers:ro",
                                                      "bipagents-envoi-vie:/envoi", "bipagents-share-vie:/partage"]
    assert wait_until(lambda: holder_of(bridge, "budget") == [], timeout=15), holder_of(bridge, "budget")
    assert not any("/lecture/" in v for v in terminal(hub, "budget")["docker_volumes"])
    assert not any("budget" in m for n in ("vie", "wellness") for m in holder_of(bridge, n))
    assert oct(os.stat(volumes[("share", "wellness")]).st_mode & 0o777) == "0o777"   # its agent writes there
    skill = (hub / "profiles" / "vie" / "skills" / "shared-data" / "SKILL.md").read_text()
    assert "/lecture/<agent>" in skill and "shared_files_get" in skill and "nobody needs to approve" in skill
    # A night routine writes straight into the volume (the reader mounts the same one).
    (volumes[("share", "wellness")] / "sommeil.csv").write_text("nuit;7h")
    share = bridge.state_dir / "shares" / "wellness"
    give_tokens(bridge, ["vie", "wellness", "budget"])
    listed = rpc(bridge, "vie", "tools/list").json()["result"]["tools"]
    hints = {t["name"]: t["annotations"]["readOnlyHint"] for t in listed}
    # Writing in its own shared folder is never asked (it writes it directly anyway); deleting is.
    assert hints == {"shared_files_list": True, "shared_files_get": True, "shared_files_write": True,
                     "shared_files_delete": False, "sandbox_sites": True, "sandbox_sites_request": True,
                     "send_file_to_service": False}
    assert bridge.post(FILES_PATH, json={"jsonrpc": "2.0", "id": 1, "method": "tools/list"},
                       headers={"Authorization": "Bearer nope"}).status_code == 401
    # Wellness shares a text and a file it made (from /envoi).
    assert call(bridge, "wellness", "shared_files_write", path="resume/semaine.md", content="7 h de sommeil") == (
        "In your shared folder: resume/semaine.md", False)
    (volumes[("envoi", "wellness")] / "graphe.png").write_bytes(b"PNG")
    assert call(bridge, "wellness", "shared_files_write", path="graphe.png", **{"from": "/envoi/graphe.png"})[1] is False
    volume = volumes[("share", "wellness")]
    assert (volume / "resume" / "semaine.md").read_text() == "7 h de sommeil" and (volume / "graphe.png").read_bytes() == b"PNG"
    assert oct(os.stat(volume / "graphe.png").st_mode & 0o777) == "0o666"           # its agent may change it
    # The folder backups take follows the volume (every minute, and at once after the tools' writes).
    assert (share / "resume" / "semaine.md").read_text() == "7 h de sommeil"
    assert (share / "sommeil.csv").read_text() == "nuit;7h"
    # Never a file of this machine: outside /envoi, through a link, or up the tree.
    os.symlink("/etc/hosts", volumes[("envoi", "wellness")] / "hosts")
    assert call(bridge, "wellness", "shared_files_write", path="h", **{"from": "/envoi/hosts"})[1] is True
    assert call(bridge, "wellness", "shared_files_write", path="h", **{"from": "/etc/hosts"})[1] is True
    (volumes[("envoi", "wellness")] / "sub").mkdir()
    (volumes[("envoi", "wellness")] / "sub" / "x.md").write_text("x")
    assert call(bridge, "wellness", "shared_files_write", path="h", **{"from": "/envoi/sub/x.md"})[1] is True
    os.mkfifo(volumes[("envoi", "wellness")] / "pipe")
    assert call(bridge, "wellness", "shared_files_write", path="h", **{"from": "/envoi/pipe"})[1] is True
    assert call(bridge, "wellness", "shared_files_write", path="../vie/x.md", content="x")[1] is True
    assert call(bridge, "wellness", "shared_files_get", agent="wellness", path="../../sandbox.json")[1] is True
    assert not (volume / "h").exists()
    # Vie reads it (a copy in its own volume), budget can't.
    text, failed = call(bridge, "vie", "shared_files_list")
    assert not failed and "Shared with you by Wellness (agent `wellness`, at /lecture/wellness" in text
    assert "resume/semaine.md" in text and "sommeil.csv" in text
    assert call(bridge, "vie", "shared_files_get", agent="wellness", path="resume/semaine.md") == (
        "Copied to /fichiers/partages/wellness/resume/semaine.md (read-only).", False)
    copy = volumes[("files", "vie")] / "partages" / "wellness" / "resume" / "semaine.md"
    assert copy.read_text() == "7 h de sommeil"
    text, failed = call(bridge, "budget", "shared_files_get", agent="wellness", path="resume/semaine.md")
    # Budget isolated: said as a setting (Alex 05/12), never « pas joignable »
    assert failed and "I'm isolated: you can change that on my page." in text, text
    assert "wellness" not in call(bridge, "budget", "shared_files_list")[0].split("Your shared folder")[1]
    # Writes and deletes only in one's own folder.
    assert call(bridge, "vie", "shared_files_delete", path="resume/semaine.md")[1] is True     # not in vie's folder
    assert (volume / "resume" / "semaine.md").exists()
    assert call(bridge, "wellness", "shared_files_delete", path="resume") == (
        "Deleted from your shared folder: resume", False)
    assert not (volume / "resume").exists() and (volume / "graphe.png").exists()
    assert not (share / "resume").exists()
    # A file of its shared folder, or of one it reads, handed to the person (MEDIA:).
    got = bridge.get("/v1/media", params={"path": "/lecture/wellness/graphe.png", "agent": "vie"}, headers=AUTH)
    assert got.status_code == 200 and got.content == b"PNG"
    got = bridge.get("/v1/media", params={"path": "/partage/sommeil.csv", "agent": "wellness"}, headers=AUTH)
    assert got.status_code == 200 and got.content == b"nuit;7h"
    assert bridge.get("/v1/media", params={"path": "/lecture/wellness/graphe.png", "agent": "budget"},
                      headers=AUTH).status_code == 404
    # Vie isolated: its mounts and copies go, and it can't fetch any more; the volume stays its source's.
    assert bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": "vie", "on": True}).status_code == 200
    # (2/12: its own folder stays mounted, read by nobody; what it read leaves its holder, shares.rs)
    assert wait_until(lambda: holder_of(bridge, "vie") == [] and "bipagents-share-vie:/lecture/vie:ro" not in
                      (holder_of(bridge, "wellness") or []), timeout=15), (holder_of(bridge, "vie"), holder_of(bridge, "wellness"))
    assert not any("/lecture/" in v for v in terminal(hub, "vie")["docker_volumes"])
    assert not any("/lecture/" in v for v in terminal(hub, "wellness")["docker_volumes"])
    assert not (volumes[("files", "vie")] / "partages" / "wellness").exists()
    refused = rpc(bridge, "vie", "tools/call", {"name": "shared_files_get",
                                                "arguments": {"agent": "wellness", "path": "graphe.png"}}).json()
    assert "result" not in refused or not_done(refused["result"]), refused   # (isolated: its file tools may be gone too)
    assert not (hub / "profiles" / "vie" / "skills" / "shared-data").exists()
    assert (volume / "graphe.png").exists()


def test_an_update_moves_the_shared_folders_into_their_volumes(bridges, fakes):
    """An install whose agents shared through folders of this machine (or the tools of 2026-10-22): at start, each
    source's folder is copied into its volume once, the folder kept as a backup, the sandboxes mount the volumes."""
    bridge, hub, volumes = isolated(bridges, fakes, agents=("vie", "wellness"))
    linked(bridge)
    old = bridge.state_dir / "shares" / "wellness"
    (old / "export").mkdir(parents=True)
    (old / "export" / "sommeil.csv").write_text("nuit;7h")
    started(bridge, hub, ["vie", "wellness"])
    assert wait_until(lambda: "bipagents-share-wellness:/lecture/wellness:ro" in (holder_of(bridge, "vie") or []),
                      timeout=10)
    assert (volumes[("share", "wellness")] / "export" / "sommeil.csv").read_text() == "nuit;7h"
    backup = bridge.state_dir / "shares" / "wellness.before-volume"
    assert (backup / "export" / "sommeil.csv").read_text() == "nuit;7h"
    assert (old / "export" / "sommeil.csv").read_text() == "nuit;7h"         # the folder kept in step with the volume
    assert wait_until(lambda: "old folder is kept as a backup" in bridge.log_tail(4000), timeout=10)
    state = json.loads((bridge.state_dir / "sandbox.json").read_text())
    # (1.2: Wellness reads Vie's too, the person's own agents read each other by default)
    assert state["shares"] == {"vie": {"folder": str(volumes[("share", "vie")])},
                               "wellness": {"folder": str(volumes[("share", "wellness")])}}
    # Started again: nothing copied twice, no second backup; the agent's changes in the volume win.
    (volumes[("share", "wellness")] / "export" / "sommeil.csv").write_text("nuit;8h")
    bridge.stop()
    bridge.start()
    assert wait_until(lambda: (old / "export" / "sommeil.csv").read_text() == "nuit;8h", timeout=15)
    assert {"wellness", "wellness.before-volume"} <= {p.name for p in (bridge.state_dir / "shares").iterdir()}
    assert not any(p.name.endswith(".before-volume.1") for p in (bridge.state_dir / "shares").iterdir())
    # The command line of the update says it too.
    bridge.stop()
    out = bridge.cli("sandbox")
    assert out.returncode == 0, out.stderr
    assert "wellness's shared folder: in bipagents-share-wellness" in out.stdout


def test_turning_isolation_off_gives_the_sandboxes_their_folders_back(bridges, fakes):
    bridge, hub, volumes = isolated(bridges, fakes, agents=("vie", "wellness"))
    linked(bridge)
    started(bridge, hub, ["vie", "wellness"])
    assert wait_until(lambda: "bipagents-share-wellness:/partage" in terminal(hub, "wellness")["docker_volumes"],
                      timeout=10)
    (volumes[("share", "wellness")] / "semaine.md").write_text("written while isolated")
    bridge.stop()
    bridge.commands.clear()
    bridge.config["sandbox"]["isolate"] = "off"
    bridge.start()
    root = bridge.state_dir / "shares"
    uploads = profile(hub, "vie") / "uploads"
    # (1.2: each reads the other's, the person's own agents read each other by default)
    assert wait_until(lambda: terminal(hub, "vie")["docker_volumes"] == [
        "/home/x/photos:/photos:ro", f"{uploads}:/fichiers:ro,z", f"{root}/vie:/partage:z",
        f"{root}/wellness:/lecture/wellness:ro,z"], timeout=15), terminal(hub, "vie")
    assert wait_until(lambda: terminal(hub, "wellness")["docker_volumes"] == [
        f"{profile(hub, 'wellness') / 'uploads'}:/fichiers:ro,z", f"{root}/wellness:/partage:z",
        f"{root}/vie:/lecture/vie:ro,z"], timeout=15), terminal(hub, "wellness")
    for name in ("vie", "wellness"):
        settings = terminal(hub, name)
        assert settings.get("docker_extra_args", []) == []
        assert not any(k.lower().endswith("proxy") for k in settings.get("docker_env", {}))
        assert settings.get("docker_network", True) is True
    # Its code asks again before it runs (the network is no longer the bridge's).
    assert wait_until(lambda: allowlist(hub, "vie") == [] and allowlist(hub, "wellness") == [], timeout=10)
    # What the agent wrote while isolated is in the folder it now mounts; the proxy is stopped, the volumes kept.
    assert (root / "wellness" / "semaine.md").read_text() == "written while isolated"
    assert wait_until(lambda: ["rm", "-f", "--ignore", "bipagents-egress"] in bridge.commands.of("podman"), timeout=10)
    assert not any(a[:2] == ["volume", "rm"] for a in bridge.commands.of("podman"))
    assert not any(a[:1] == ["run"] for a in bridge.commands.of("podman"))
    state = json.loads((bridge.state_dir / "sandbox.json").read_text())
    assert not state.get("agents") and not state.get("shares")
    assert wait_until(lambda: "sandbox not isolated any more" in bridge.log_tail(4000), timeout=10)
    skill = (hub / "profiles" / "vie" / "skills" / "shared-data" / "SKILL.md").read_text()
    assert "shared_files_get" not in skill
    # The sites' list is kept, with no effect, and the app says so.
    view = bridge.get("/v1/agents/vie/sandbox/sites", headers=AUTH).json()
    assert view["effective"] is False and view["why"] == "isolation"
    # Started again: nothing more to change.
    bridge.stop()
    bridge.commands.clear()
    bridge.start()
    time.sleep(2)
    assert not any("terminal." in " ".join(a) for a in bridge.commands.of("hermes"))
    assert not any(a[:1] == ["rm"] for a in bridge.commands.of("podman"))


def site_cards(bridge, agent):
    items = bridge.get("/v1/approvals", params={"agent": agent}, headers=AUTH).json()["items"]
    return [i for i in items if i["run_id"].startswith("bip-site-")]


def send_report(bridge, *rows):
    """What the proxy writes when it cuts a send (egress_proxy.py)."""
    reports = bridge.state_dir / "sandbox-proxy" / "reports" / "sends.jsonl"
    with reports.open("a") as f:
        for agent, host, size in rows:
            f.write(json.dumps({"kind": "send", "agent": agent, "host": host, "bytes": size, "day": False,
                                "at": int(time.time())}) + "\n")
    return reports


def test_a_send_cut_asks_the_person_once_and_autoriser_validates_the_site(bridges, fakes):
    """Reading is open; the proxy cut a 2 MB upload of vie's to a site nobody validated (its report): ONE card for the
    person, « Vie veut envoyer des données à upload.example.net (environ 2 Mo) — Autoriser / Refuser », among the
    approvals; the agent can ask first (on the same card, a moment later); an older app's answer; the app's list."""
    bridge, hub, volumes = isolated(bridges, fakes, agents=("vie", "wellness"))
    started(bridge, hub, ["vie", "wellness"])
    view = bridge.get("/v1/agents/vie/sandbox/sites", headers=AUTH).json()
    assert view["reading_open"] is True and "all_sites" not in view and view["sites"] == []
    reports = bridge.state_dir / "sandbox-proxy" / "reports" / "sends.jsonl"
    assert reports.parent.is_dir()
    send_report(bridge, ("vie", "upload.example.net", 2 * 1024 * 1024), ("vie", "upload.example.net", 2 * 1024 * 1024),
                ("vie", "localhost", 99999), ("nobody", "x.fr", 99999))
    assert wait_until(lambda: len(site_cards(bridge, "vie")) == 1, timeout=10)
    assert wait_until(lambda: not reports.exists(), timeout=5)
    card = site_cards(bridge, "vie")[0]
    assert card["bip_site"] == "upload.example.net" and card["choices"] == ["always", "deny", "deny_always"]
    # in the agent's language (here the place's, English: 2026-11-02, API readers got French whatever the language)
    assert card["description"] == "Vie wants to send data to upload.example.net (about 2 MB)"
    assert card["bip_site_kind"] == "send" and card["bip_site_send_bytes"] == 2 * 1024 * 1024
    assert card["bip_site_via"] == "proxy" and card["session_id"] is None
    assert "a send to a site not validated was cut" in bridge.log_tail(20000)
    # The agent asks first for another one, with its reason; and lists what it has.
    give_tokens(bridge, ["vie", "wellness"])
    text, error = call(bridge, "vie", "sandbox_sites_request", host="https://api.meteo.fr/v1", reason="la pluie demain")
    assert not error and "api.meteo.fr" in text
    assert call(bridge, "vie", "sandbox_sites_request", host="pypi.org")[0] == "You may send to it already."
    assert call(bridge, "vie", "sandbox_sites_request", host="10.0.0.1")[1] is True
    # one card, not two: the sites asked a moment apart gather
    [card] = site_cards(bridge, "vie")
    assert card["bip_sites"] == ["upload.example.net", "api.meteo.fr"] and card["bip_site"] == "upload.example.net"
    assert card["description"] == "Vie wants to send data to 2 sites (about 2 MB): upload.example.net, api.meteo.fr"
    assert card["bip_site_reason"] == "la pluie demain" and card["command"] == "upload.example.net, api.meteo.fr"
    assert site_cards(bridge, "wellness") == []
    # An older app (« Autoriser toujours », the first site shown): that one; the other waits on a card of its own.
    answered = bridge.post(f"/v1/agents/vie/sandbox/sites/requests/{card['request_id']}", json={"allow": True},
                           headers=AUTH)
    assert answered.status_code == 200, answered.text
    assert [s["host"] for s in answered.json()["sites"]] == ["upload.example.net"]
    assert answered.json()["sites"][0]["by"] == "request"
    [left] = site_cards(bridge, "vie")
    assert left["bip_sites"] == ["api.meteo.fr"] and left["request_id"] != card["request_id"]
    # « Refuser » from a notification
    denied = bridge.post("/v1/approve", json={"agent": "vie", "run_id": left["run_id"], "choice": "deny"}, headers=AUTH)
    assert denied.status_code == 200 and denied.json()["choice"] == "deny", denied.text
    assert site_cards(bridge, "vie") == []
    assert bridge.post(f"/v1/agents/vie/sandbox/sites/requests/{left['request_id']}",
                       json={"allow": True}, headers=AUTH).status_code == 404
    # validated for vie only, its counts reset in the proxy
    policy = json.loads((bridge.state_dir / "sandbox-proxy" / "policy" / "sites.json").read_text())
    assert policy["agents"]["vie"]["hosts"] == ["upload.example.net"] and policy["agents"]["vie"]["reset"] > 0
    assert policy["agents"]["wellness"]["hosts"] == [] and "any" not in policy["agents"]["wellness"]
    kept = decisions(bridge, "vie")
    assert [(k["command"], k["choice"], k["topic"]) for k in kept] == [
        ("upload.example.net", "always", "site"), ("api.meteo.fr", "deny", "site")]
    # « Refuser » (no turn followed here: the agent's programs still sending after it): the proxy's next cut asks
    # nothing, the agent's own request neither; nothing kept for later (test_cards_resume.py: a later turn asks again).
    # A validated site is never asked about.
    send_report(bridge, ("vie", "api.meteo.fr", 80000), ("vie", "upload.example.net", 5 * 1024 * 1024))
    assert wait_until(lambda: not reports.exists(), timeout=10)
    time.sleep(0.5)
    assert site_cards(bridge, "vie") == []
    assert call(bridge, "vie", "sandbox_sites_request", host="api.meteo.fr")[1] is True
    # The app's list: the registries always validated, the sites with their date, one added by hand, one removed.
    view = bridge.get("/v1/agents/vie/sandbox/sites", headers=AUTH).json()
    assert "pypi.org" in view["registries"] and view["effective"] is True and view["why"] is None
    # a « Refuser » is not listed (that request only); the proxy holds nothing for it
    assert view["refused"] == []
    assert "refused" not in json.loads((bridge.state_dir / "sandbox-proxy" / "policy" / "sites.json").read_text())[
        "agents"]["vie"]
    assert bridge.post("/v1/agents/vie/sandbox/sites", json={"host": "*.ouraring.com"}, headers=AUTH).status_code == 200
    for bad in ("localhost", "*.com", "192.168.1.1", "nas.local"):
        assert bridge.post("/v1/agents/vie/sandbox/sites", json={"host": bad}, headers=AUTH).status_code == 422, bad
    assert bridge.delete("/v1/agents/vie/sandbox/sites/upload.example.net", headers=AUTH).status_code == 200
    assert bridge.delete("/v1/agents/vie/sandbox/sites/upload.example.net", headers=AUTH).status_code == 404
    assert bridge.get("/v1/agents/nobody/sandbox/sites", headers=AUTH).status_code == 404
    assert bridge.get("/v1/agents/vie/sandbox/sites").status_code == 401
    listed = call(bridge, "vie", "sandbox_sites")[0]
    assert "*.ouraring.com" in listed and "upload.example.net" not in listed and "pypi.org" in listed
    assert "every public HTTPS site is open" in listed
    policy = json.loads((bridge.state_dir / "sandbox-proxy" / "policy" / "sites.json").read_text())
    assert policy["agents"]["vie"]["hosts"] == ["*.ouraring.com"]
    # the proxy's counts of the day, shown with the list
    usage = {"day": time.strftime("%Y-%m-%d", time.gmtime()), "at": int(time.time()),
             "agents": {"vie": {"sent": 1234, "received": 5678, "unvalidated": 1000, "connections": 3, "held": False}}}
    (bridge.state_dir / "sandbox-proxy" / "reports" / "usage.json").write_text(json.dumps(usage))
    today = bridge.get("/v1/agents/vie/sandbox/sites", headers=AUTH).json()["today"]
    assert today["received"] == 5678 and today["sent"] == 1234


def test_a_card_a_site_joined_after_it_was_shown_is_answered_as_it_is_now(bridges, fakes):
    """5/11 (Alex's Garmin test, « cartes à revalider »): the app drew a card with one site; a second site joined it a
    moment later; « Autoriser » for the card the app saw (its version) does nothing (409) and the conversation is told;
    the card read again has both sites, same card; « Autoriser » for it validates both, no second card."""
    bridge, hub, volumes = isolated(bridges, fakes, agents=("vie", "wellness"))
    started(bridge, hub, ["vie", "wellness"])
    reports = send_report(bridge, ("vie", "connect.garmin.com", 4000))
    assert wait_until(lambda: len(site_cards(bridge, "vie")) == 1, timeout=10)
    shown = site_cards(bridge, "vie")[0]
    assert shown["bip_sites"] == ["connect.garmin.com"] and shown["bip_sites_version"] == 1
    main = bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "vie"}).json()
    send_report(bridge, ("vie", "sso.garmin.com", 2000))
    assert wait_until(lambda: not reports.exists(), timeout=10)
    assert wait_until(lambda: site_cards(bridge, "vie")[0]["bip_sites_version"] == 2, timeout=10)
    # the conversation showing it is told (its version grew: the phones read it again)
    assert wait_until(lambda: bridge.get("/v1/threads/main", headers=AUTH, params={"agent": "vie"}).json()["version"]
                      > main["version"], timeout=10)
    stale = bridge.post(f"/v1/agents/vie/sandbox/sites/requests/{shown['request_id']}", headers=AUTH,
                        json={"allow": True, "hosts": shown["bip_sites"], "version": 1})
    assert stale.status_code == 409, stale.text
    [now] = site_cards(bridge, "vie")
    assert now["request_id"] == shown["request_id"] and now["bip_sites"] == ["connect.garmin.com", "sso.garmin.com"]
    answered = bridge.post(f"/v1/agents/vie/sandbox/sites/requests/{now['request_id']}", headers=AUTH,
                           json={"allow": True, "hosts": now["bip_sites"], "version": now["bip_sites_version"]})
    assert answered.status_code == 200, answered.text
    assert sorted(s["host"] for s in answered.json()["sites"]) == ["connect.garmin.com", "sso.garmin.com"]
    assert site_cards(bridge, "vie") == [], "a second card to answer again"


def test_the_sites_kept_before_reading_was_open_stay_validated(bridges, fakes):
    """An install from before 2026-10-28: its « Tous les sites » choices and visited sites are dropped, the sites the
    person allowed are the agent's validated sites, an old reading card still answers."""
    bridge, hub, _ = isolated(bridges, fakes, agents=("vie", "wellness"))
    bridge.state_dir.mkdir(parents=True, exist_ok=True)
    old = {"agents": {"vie": {"token": "t" * 32, "all_sites": False, "refused": {},
                              "sites": [{"host": "data.gouv.fr", "at": "2026-10-24T10:00:00+00:00", "by": "request"}],
                              "visited": {"www.lemonde.fr": time.time()}}},
           "pending": [{"id": "oldcard1", "agent": "vie", "host": "a.fr", "hosts": ["a.fr"], "reason": "",
                        "via": "proxy", "at": time.time()}]}
    (bridge.state_dir / "sandbox-sites.json").write_text(json.dumps(old))
    started(bridge, hub, ["vie", "wellness"])
    policy = json.loads((bridge.state_dir / "sandbox-proxy" / "policy" / "sites.json").read_text())
    assert policy["agents"]["vie"]["hosts"] == ["data.gouv.fr"] and "any" not in policy["agents"]["vie"]
    # a French place: the card in French
    assert bridge.patch("/v1/notebook/settings", json={"language": "fr"}, headers=AUTH).status_code == 200
    [card] = site_cards(bridge, "vie")
    assert card["description"] == "Vie veut envoyer des données à a.fr" and card["bip_site_send_bytes"] == 0
    # an older app's « Tous les sites pour Vie » on it: the sites on the card, not every site
    opened = bridge.post("/v1/approve", json={"agent": "vie", "run_id": card["run_id"], "choice": "all_sites"},
                         headers=AUTH)
    assert opened.status_code == 200 and opened.json()["choice"] == "always", opened.text
    view = bridge.get("/v1/agents/vie/sandbox/sites", headers=AUTH).json()
    assert [s["host"] for s in view["sites"]] == ["data.gouv.fr", "a.fr"]
    assert "visited" not in json.loads((bridge.state_dir / "sandbox-sites.json").read_text())["agents"]["vie"]


def test_the_offer_caps_downloads_connections_processors_and_refuses_piracy(bridges, fakes):
    """On an offer place (`cloud`): each sandbox's share of the processors (`--cpus`), the proxy's daily download
    limit and connections per minute, and the piracy/tracker blocklist fetched by the bridge (here from a local
    server) for the proxy; the agents' visible browsers go through the proxy, known by their address."""
    import http.server
    import threading

    class Lists(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            body = (b"# Title: piracy\n0.0.0.0 thepiratebay.example\n||rarbg.example^\n" if self.path == "/piracy.txt"
                    else b"tracker.opentrackr.example\n")
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *args):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Lists)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        bridge, hub, _ = isolated(bridges, fakes, agents=("vie", "wellness"))
        port = server.server_address[1]
        bridge.config["cloud"] = True
        bridge.config["sandbox"]["blocklist_urls"] = [f"http://127.0.0.1:{port}/piracy.txt",
                                                     f"http://127.0.0.1:{port}/torrent.txt"]
        bridge.config.setdefault("browser", {})["enabled"] = True
        bridge.config["browser"]["runtime"] = "podman"
        (bridge.data / "browsers" / "vie").mkdir(parents=True)
        (bridge.data / "browsers" / "vie" / "ports.json").write_text('{"cdp": 9602, "vnc": 9603}')
        started(bridge, hub, ["vie", "wellness"])
        vie = terminal(hub, "vie")
        assert vie["docker_extra_args"][:3] == ["--network=bipagents-sandbox", "--dns=127.0.0.1", "--cpus=1.5"]
        assert [a.startswith("--volumes-from=bipagents-lecture-") for a in vie["docker_extra_args"][3:]] == [True]
        policy = json.loads((bridge.state_dir / "sandbox-proxy" / "policy" / "sites.json").read_text())
        assert policy["limits"] == {"send_site_hour": 65536, "send_day": 262144,
                                    "download_day": 2048 * 1024 * 1024, "connections_minute": 300}
        # vie's browser: 10.233.82.11 (its DevTools port is the second pair of the range)
        assert policy["browsers"] == {"10.233.82.11": "vie"}
        podman = bridge.commands.of("podman")
        assert ["network", "create", "--subnet", "10.233.82.0/24", "bipagents-browsers"] in podman
        run = next(args for args in podman if args[:1] == ["run"])
        assert "bipagents-browsers:ip=10.233.82.2" in run and "BIP_BROWSERS=10.233.82.2" in run
        blocklist = bridge.state_dir / "sandbox-proxy" / "policy" / "blocklist.txt"
        assert wait_until(blocklist.exists, timeout=10)
        names = [l for l in blocklist.read_text().splitlines() if l and not l.startswith("#")]
        assert names == ["rarbg.example", "thepiratebay.example", "tracker.opentrackr.example"]
    finally:
        server.shutdown()


def test_a_deleted_agent_loses_its_volumes(bridges, fakes):
    bridge, hub, _ = isolated(bridges, fakes, agents=("vie", "wellness"))
    linked(bridge)
    started(bridge, hub, ["vie", "wellness"])
    assert wait_until(lambda: "wellness" in json.loads((bridge.state_dir / "sandbox.json").read_text()).get("shares", {}),
                      timeout=10)
    bridge.commands.clear()
    assert bridge.delete("/v1/agents/wellness", headers=AUTH).status_code == 204
    podman = bridge.commands.of("podman")
    assert ["volume", "rm", "-f", "bipagents-files-wellness"] in podman
    assert ["volume", "rm", "-f", "bipagents-envoi-wellness"] in podman
    assert ["volume", "rm", "-f", "bipagents-share-wellness"] in podman
    assert not (bridge.state_dir / "shares" / "wellness").exists()
    assert "bipagents-share-wellness:/lecture/wellness:ro" not in terminal(hub, "vie")["docker_volumes"]
    # its holder goes with it, and Vie's is made again without it (2/12, shares.rs)
    assert any(a[:2] == ["rm", "-f"] and a[2].startswith("bipagents-lecture-") and a[2].endswith("-wellness") for a in podman)
    assert holder_of(bridge, "vie") == []
    assert "wellness" not in json.loads((bridge.state_dir / "sandbox.json").read_text()).get("holders", {})
    assert "wellness" not in json.loads((bridge.state_dir / "sandbox.json").read_text())["agents"]
    assert "wellness" not in json.loads((bridge.state_dir / "sandbox-sites.json").read_text())["agents"]


def test_the_command_line_isolates_and_says_what_each_agent_got(bridges, fakes):
    bridge, hub, _ = isolated(bridges, fakes, agents=("vie",))
    bridge.write_config()
    out = bridge.cli("sandbox")
    assert out.returncode == 0, out.stderr
    assert "network: bipagents-sandbox (no route out), registries through http://10.233.80.2:3128" in out.stdout
    assert ("vie: isolated (volumes: /home/x/photos:/photos:ro bipagents-files-vie:/fichiers:ro "
            "bipagents-envoi-vie:/envoi bipagents-share-vie:/partage); still mounted by hand: /home/x/photos:/photos:ro") \
        in out.stdout
    assert tomllib.loads(bridge.toml_text())["agents"]["vie"]["upload_dir_container"] == "/fichiers"


def test_a_sandbox_holding_its_desktop_browser_is_left_as_it_was(bridges, fakes):
    """An install without the visible browser's containers: Hermes' Bot Desktop, and the browser the agent drives,
    run in the sandbox, which needs the internet. That sandbox is not isolated at all: its folders stay mounted, so
    Hermes keeps asking the person before risky commands (never code with the open internet and no question asked)."""
    bridge, hub, _ = isolated(bridges, fakes, agents=("vie",))
    (hub / "config.yaml").write_text(yaml.safe_dump({"bot_desktop": {"auto_start": True}}))
    bridge.start()
    wait_registered(bridge, ["vie"])
    time.sleep(1)
    vie = terminal(hub, "vie")
    assert any(v.startswith("/") and v.endswith(":/fichiers:ro,z") for v in vie["docker_volumes"])
    assert not any(v.startswith("bipagents-") for v in vie["docker_volumes"])
    assert vie.get("docker_network", True) is True and not vie.get("docker_extra_args")
    assert not any(k.lower().endswith("proxy") for k in vie.get("docker_env", {}))
    assert not any(a[:1] == ["run"] or a[:2] == ["network", "create"] for a in bridge.commands.of("podman"))
    servers = yaml.safe_load((hub / "profiles" / "vie" / "config.yaml").read_text())["mcp_servers"]
    assert "bipagents_files" not in servers


PROXY_SCRIPT = Path(__file__).resolve().parents[2] / "bridge-rs" / "assets" / "sandbox" / "egress_proxy.py"
# The proxy as the bridge runs it, with one change: every site is a server of this test (its checks of addresses and
# names are its own unit tests'; here no name is looked up and nothing leaves this machine).
LOCAL_SITES = """
import asyncio, importlib.util, os, sys
spec = importlib.util.spec_from_file_location("egress", sys.argv[1])
proxy = importlib.util.module_from_spec(spec)
spec.loader.exec_module(proxy)
proxy.SINK_IDLE = 0.5
site = int(os.environ["TEST_SITE_PORT"])
async def resolve(host, port):
    return ["127.0.0.1"]
async def connect(addresses, port):
    return await asyncio.open_connection("127.0.0.1", site)
proxy.resolve, proxy.connect = resolve, connect
asyncio.run(proxy.main())
"""


class Site(threading.Thread):
    """A site: reads what comes (counted), answers a GET with `serve` bytes."""

    def __init__(self, serve=0):
        super().__init__(daemon=True)
        self.serve, self.received = serve, 0
        self.sock = socket.socket()
        self.sock.bind(("127.0.0.1", 0))
        self.sock.listen(16)
        self.port = self.sock.getsockname()[1]

    def run(self):
        while True:
            try:
                conn, _ = self.sock.accept()
            except OSError:
                return
            threading.Thread(target=self.one, args=(conn,), daemon=True).start()

    def one(self, conn):
        try:
            first = conn.recv(65536)
            self.received += len(first)
            if self.serve:
                conn.sendall(b"y" * self.serve)
            else:
                while True:
                    data = conn.recv(65536)
                    if not data:
                        break
                    self.received += len(data)
        except OSError:
            pass
        conn.close()


def record(kind, size):
    return bytes([kind, 3, 3]) + size.to_bytes(2, "big") + b"x" * size


def through(port, host, token, payload, wait_answer=0):
    """A CONNECT (as `vie` when `token`: credentials, as before 22/11; else none, the proxy knowing the sandbox by its
    address), then `payload` (a TLS-looking stream); returns the status line and what came back."""
    sock = socket.create_connection(("127.0.0.1", port), timeout=10)
    auth = f"Proxy-Authorization: Basic {base64.b64encode(f'vie:{token}'.encode()).decode()}\r\n" if token else ""
    sock.sendall(f"CONNECT {host}:443 HTTP/1.1\r\n{auth}\r\n".encode())
    head = b""
    while b"\r\n\r\n" not in head:
        head += sock.recv(1)
    got = 0
    try:
        sock.sendall(payload)
        while got < wait_answer:
            data = sock.recv(1 << 20)
            if not data:
                break
            got += len(data)
    except OSError:
        pass
    sock.close()
    return head.split(b"\r\n")[0].decode(), got


def test_the_real_proxy_cuts_a_big_upload_and_the_person_gets_one_card(bridges, fakes):
    """The proxy, run with the bridge's own policy and reports folder: a 2 MB upload to a site vie's person never
    validated is cut past the hour's budget and becomes ONE card; a page read and a 5 MB download pass; once the person
    validated the site, the same upload goes whole."""
    bridge, hub, _ = isolated(bridges, fakes, agents=("vie", "wellness"))
    # vie's sandbox as podman sees it (22/11): its address on the sandboxes' network is this test's own
    bridge.commands.rule("podman", ["ps", "-q", "--filter", "label=hermes-agent=1", "--filter", "network=bipagents-sandbox"],
                         stdout="c0ffee01\nc0ffee02\n")
    bridge.commands.rule("podman", ["inspect", "--type", "container"],
                         stdout="vie 127.0.0.1\nstranger 127.0.0.9\n")
    started(bridge, hub, ["vie", "wellness"])
    token = None    # no credentials: vie is known by its address
    proxy_dir = bridge.state_dir / "sandbox-proxy"
    policy_file = proxy_dir / "policy" / "sites.json"
    assert wait_until(lambda: json.loads(policy_file.read_text()).get("sandboxes") == {"127.0.0.1": "vie"},
                      timeout=20), policy_file.read_text()
    site = Site()
    site.start()
    reader = Site(serve=5 * 1024 * 1024)
    reader.start()
    port = free_port()
    env = {"BIP_POLICY": str(proxy_dir / "policy" / "sites.json"), "BIP_REPORTS": str(proxy_dir / "reports" / "sends.jsonl"),
           "BIP_PORT": str(port), "BIP_ALLOW": "pypi.org", "TEST_SITE_PORT": str(site.port), "PATH": "/usr/bin:/bin",
           "BIP_SANDBOXES": "127.0.0.1"}
    proc = subprocess.Popen([sys.executable, "-I", "-u", "-c", LOCAL_SITES, str(PROXY_SCRIPT)], env=env,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    try:
        def up():
            try:
                socket.create_connection(("127.0.0.1", port), timeout=0.2).close()
                return True
            except OSError:
                return False
        assert wait_until(up, timeout=10)
        hello = record(22, 517)
        # a page read: a request's worth
        status, _ = through(port, "www.example-news.fr", token, hello + record(23, 400))
        assert status == "HTTP/1.1 200 Connection established"
        # the upload: cut, measured, reported
        upload = hello + b"".join(record(23, 16384) for _ in range(128))
        status, _ = through(port, "upload.example.net", token, upload)
        assert status == "HTTP/1.1 200 Connection established"
        assert wait_until(lambda: len(site_cards(bridge, "vie")) == 1, timeout=15)
        [card] = site_cards(bridge, "vie")
        assert card["bip_site"] == "upload.example.net" and card["bip_site_kind"] == "send"
        assert 1.5 * 1024 * 1024 < card["bip_site_send_bytes"] <= 2.2 * 1024 * 1024
        assert card["description"].startswith("Vie wants to send data to upload.example.net (about 2")
        assert site.received < 64 * 1024 + 2000 + 600       # the read, at most the hour's budget, the handshakes
        # a download of any size passes (the site answering is another server: the proxy counts what it gets)
        proc.kill()
        proc.wait()
        env["TEST_SITE_PORT"] = str(reader.port)
        proc = subprocess.Popen([sys.executable, "-I", "-u", "-c", LOCAL_SITES, str(PROXY_SCRIPT)], env=env,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        assert wait_until(up, timeout=10)
        status, got = through(port, "files.example.net", token, hello + record(23, 300), wait_answer=5 * 1024 * 1024)
        assert status == "HTTP/1.1 200 Connection established" and got == 5 * 1024 * 1024
        # « Autoriser »: validated, the same upload goes whole
        assert bridge.post(f"/v1/agents/vie/sandbox/sites/requests/{card['request_id']}",
                           json={"allow": True, "hosts": ["upload.example.net"]}, headers=AUTH).status_code == 200
        proc.kill()
        proc.wait()
        env["TEST_SITE_PORT"] = str(site.port)
        proc = subprocess.Popen([sys.executable, "-I", "-u", "-c", LOCAL_SITES, str(PROXY_SCRIPT)], env=env,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        assert wait_until(up, timeout=10)
        before = site.received
        through(port, "upload.example.net", token, upload)
        assert wait_until(lambda: site.received - before >= len(upload), timeout=10)
        time.sleep(4)
        assert site_cards(bridge, "vie") == []
    finally:
        proc.kill()
        site.sock.close()
        reader.sock.close()


def test_a_sandbox_the_proxy_does_not_know_yet_is_asked_about_and_an_old_token_opens_nothing(bridges, fakes):
    """22/11 (enquete-antibot): the agent's old token, read in a sandbox before the update and used from another
    sandbox, opens nothing but the registries; a sandbox just started (an address the proxy doesn't know) waits a
    moment while the bridge asks podman whose it is, then reads its sites."""
    bridge, hub, _ = isolated(bridges, fakes, agents=("vie",))
    listed, inspected = bridge.root / "podman-ps.txt", bridge.root / "podman-inspect.txt"
    listed.write_text("")
    inspected.write_text("")
    bridge.commands.rule("podman", ["ps", "-q", "--filter", "label=hermes-agent=1", "--filter", "network=bipagents-sandbox"],
                         stdout_file=str(listed))
    bridge.commands.rule("podman", ["inspect", "--type", "container"], stdout_file=str(inspected))
    started(bridge, hub, ["vie"])
    token = json.loads((bridge.state_dir / "sandbox-sites.json").read_text())["agents"]["vie"]["token"]
    proxy_dir = bridge.state_dir / "sandbox-proxy"
    site = Site()
    site.start()
    port = free_port()
    env = {"BIP_POLICY": str(proxy_dir / "policy" / "sites.json"), "BIP_REPORTS": str(proxy_dir / "reports" / "sends.jsonl"),
           "BIP_PORT": str(port), "BIP_ALLOW": "pypi.org", "TEST_SITE_PORT": str(site.port), "PATH": "/usr/bin:/bin",
           "BIP_SANDBOXES": "127.0.0.1", "BIP_WHO_WAIT": "1"}
    proc = subprocess.Popen([sys.executable, "-I", "-u", "-c", LOCAL_SITES, str(PROXY_SCRIPT)], env=env,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    try:
        def up():
            try:
                socket.create_connection(("127.0.0.1", port), timeout=0.2).close()
                return True
            except OSError:
                return False
        assert wait_until(up, timeout=10)
        hello = record(22, 517)
        status, _ = through(port, "www.example-news.fr", token, hello)
        assert status.startswith("HTTP/1.1 403 Sandbox not recognised yet"), status
        status, _ = through(port, "pypi.org", None, hello)
        assert status == "HTTP/1.1 200 Connection established"
        # podman now lists it (a container just started): the next request waits for the bridge, then goes through
        listed.write_text("c0ffee01\n")
        inspected.write_text("vie 127.0.0.1\n")
        env["BIP_WHO_WAIT"] = "15"
        proc.kill()
        proc.wait()
        proc = subprocess.Popen([sys.executable, "-I", "-u", "-c", LOCAL_SITES, str(PROXY_SCRIPT)], env=env,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        assert wait_until(up, timeout=10)
        status, _ = through(port, "www.example-news.fr", None, hello)
        assert status == "HTTP/1.1 200 Connection established", (status, bridge.log_tail(3000))
        assert "sandboxes known to the proxy by their address" in bridge.log_tail(6000)
        assert token not in bridge.log_tail(20000)
    finally:
        proc.kill()
        site.sock.close()


def test_a_bot_checks_host_is_never_asked_of_the_person(bridges, fakes):
    """22/11 (enquete-antibot): a card « Quotidien veut envoyer des données à challenges.cloudflare.com » came up and a
    bench's script accepted it. A bot check's host or a captcha-solving service is never a card: the proxy's report of
    a send cut there, and the agent's own request, are answered at once (what to do instead); the person can't add one
    in « Sites autorisés »; the proxy's file never lists one."""
    bridge, hub, _ = isolated(bridges, fakes, agents=("vie",))
    started(bridge, hub, ["vie"])
    give_tokens(bridge, ["vie"])
    reports = send_report(bridge, ("vie", "challenges.cloudflare.com", 90 * 1024), ("vie", "api.2captcha.com", 70 * 1024))
    assert wait_until(lambda: not reports.exists(), timeout=10)
    time.sleep(0.5)
    assert site_cards(bridge, "vie") == []
    for host in ("challenges.cloudflare.com", "hcaptcha.com", "2captcha.com"):
        text, error = call(bridge, "vie", "sandbox_sites_request", host=host, reason="passer la vérification")
        assert error and "« Prendre la main »" in text, (host, text)
    assert "never asked of the person" in bridge.log_tail(20000)
    assert site_cards(bridge, "vie") == []
    for host in ("challenges.cloudflare.com", "*.hcaptcha.com", "capsolver.com"):
        assert bridge.post("/v1/agents/vie/sandbox/sites", json={"host": host}, headers=AUTH).status_code == 422, host
    policy = (bridge.state_dir / "sandbox-proxy" / "policy" / "sites.json").read_text()
    assert "cloudflare" not in policy and "captcha" not in policy


def test_a_sandbox_container_started_is_known_at_once_from_podmans_events(bridges, fakes):
    """Review 1 of antibot-guard (R5): a freed address stayed its old agent's until the next look (15 s). The bridge
    follows podman's events for the sandboxes' containers (a start, a death, a removal) and reads their addresses again
    at once."""
    bridge, hub, _ = isolated(bridges, fakes, agents=("vie",))
    listed, inspected, go = bridge.root / "podman-ps.txt", bridge.root / "podman-inspect.txt", bridge.root / "events-go"
    listed.write_text("")
    inspected.write_text("")
    ps = ["ps", "-q", "--filter", "label=hermes-agent=1", "--filter", "network=bipagents-sandbox"]
    bridge.commands.rule("podman", ps, stdout_file=str(listed))
    bridge.commands.rule("podman", ["inspect", "--type", "container"], stdout_file=str(inspected))
    bridge.commands.rule("podman", ["events"], stdout="start\n", hold=str(go), times=1)
    started(bridge, hub, ["vie"])
    policy_file = bridge.state_dir / "sandbox-proxy" / "policy" / "sites.json"
    looks = lambda: sum(1 for args in bridge.commands.of("podman") if args[:len(ps)] == ps)  # noqa: E731
    assert wait_until(lambda: looks() >= 1, timeout=20)
    events = [args for args in bridge.commands.of("podman") if args[:1] == ["events"]]
    assert events and "label=hermes-agent=1" in events[0] and "event=died" in events[0], events
    # right after a look (the next one is 15 s away): a container starts, podman says so
    before = looks()
    assert wait_until(lambda: looks() > before, timeout=20)
    listed.write_text("c0ffee01\n")
    inspected.write_text("vie 10.233.80.7\n")
    go.write_text("")
    assert wait_until(lambda: json.loads(policy_file.read_text()).get("sandboxes") == {"10.233.80.7": "vie"},
                      timeout=4), policy_file.read_text()


# --- what an agent reads: its holder (shares.rs, 2/12) ---------------------------------------------------------------

def holder_of(bridge, name):
    """The mounts `name`'s holder was last made with (its last `podman create --replace`), or None."""
    made = [a for a in bridge.commands.of("podman") if a[:2] == ["create", "--replace"]
            and any(x.startswith("bipagents-lecture-") and x.endswith(f"-{name}") for x in a)]
    if not made:
        return None
    return [made[-1][i + 1] for i, x in enumerate(made[-1]) if x == "-v"]


def reading(hub, name):
    """What of `name`'s profile Hermes rebuilds it for: its terminal settings and its .env's terminal lines."""
    env = [line for line in (hub / "profiles" / name / ".env").read_text().splitlines() if line.startswith("TERMINAL_")]
    term = terminal(hub, name)
    return term.get("docker_volumes"), term.get("docker_extra_args"), env


def test_what_an_agent_reads_is_in_its_holder_and_a_change_of_reads_changes_no_profile(bridges, fakes):
    """2/12 lab: each agent read every other through its own docker_volumes, so a new agent rewrote every profile and
    Hermes rebuilt each (~2 s each, one at a time). What it reads is mounted from its holder (`--volumes-from`, fixed
    in its profile); the old mounts of /lecture go once, at the first start (the place here had them), and a start
    again changes nothing."""
    bridge, hub, _ = isolated(bridges, fakes)
    started(bridge, hub, ["vie", "wellness"])
    assert wait_until(lambda: holder_of(bridge, "vie") == ["bipagents-share-wellness:/lecture/wellness:ro"], timeout=15), \
        bridge.commands.of("podman")
    assert holder_of(bridge, "wellness") == ["bipagents-share-vie:/lecture/vie:ro"]
    made = [a for a in bridge.commands.of("podman") if a[:2] == ["create", "--replace"]][-1]
    assert "--rootfs" in made and "bipagents.role=lecture" in made and made[-1] == "true"   # no image, never started
    assert wait_until(lambda: terminal(hub, "vie")["docker_volumes"] == [
        "/home/x/photos:/photos:ro", "bipagents-files-vie:/fichiers:ro", "bipagents-envoi-vie:/envoi",
        "bipagents-share-vie:/partage"], timeout=15), terminal(hub, "vie")
    holder = [a for a in terminal(hub, "vie")["docker_extra_args"] if a.startswith("--volumes-from=")]
    assert len(holder) == 1 and holder[0].startswith("--volumes-from=bipagents-lecture-") and holder[0].endswith("-vie")
    before = reading(hub, "vie")
    # Wellness set apart: Vie reads it no more — its holder made again, its profile untouched
    put = bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": "wellness", "on": True})
    assert put.status_code == 200, put.text
    assert wait_until(lambda: holder_of(bridge, "vie") == [], timeout=15), holder_of(bridge, "vie")
    time.sleep(1)
    assert reading(hub, "vie") == before
    # a start again: nothing to migrate, nothing written
    bridge.commands.clear()
    bridge.restart()
    wait_registered(bridge, ["vie", "wellness"])
    time.sleep(3)
    assert reading(hub, "vie") == before


def test_the_health_agents_folder_is_read_unless_the_person_isolates_it(bridges, fakes):
    """Alex 05/12 (« Vie lit Wellness »: Oura, Garmin, the night's sleep, empty since 1.2): the health agent has no rule
    of its own. With « Santé » on, after a restart too, its folder stays in Vie's holder; isolated by the person
    (« Isoler cet agent ? » Oui), it leaves; taken out, it is there again, its volume as it was. Red before
    (53e919aee): « Santé » on took it out of every holder."""
    bridge, hub, _ = isolated(bridges, fakes)
    started(bridge, hub, ["vie", "wellness"])
    read = ["bipagents-share-wellness:/lecture/wellness:ro"]
    assert wait_until(lambda: holder_of(bridge, "vie") == read, timeout=15)
    on = bridge.patch("/v1/agents/wellness/settings", headers=AUTH, json={"health": True})
    assert on.status_code == 200, on.text
    # (the holder is made again only when what it mounts changes: its last making is what Vie reads)
    bridge.restart()
    wait_registered(bridge, ["vie", "wellness"])
    assert holder_of(bridge, "vie") == read, bridge.commands.of("podman")
    assert any(a.startswith("--volumes-from=bipagents-lecture-") for a in terminal(hub, "vie")["docker_extra_args"])
    isolate = bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": "wellness", "on": True})
    assert isolate.status_code == 200, isolate.text
    assert wait_until(lambda: holder_of(bridge, "vie") == [], timeout=15), holder_of(bridge, "vie")
    assert not any("/lecture/wellness" in v for v in terminal(hub, "vie")["docker_volumes"])
    assert bridge.get("/v1/agents/wellness/settings", headers=AUTH).json()["health"]["on"] is True
    assert bridge.put("/v1/agent-rules/isolated", headers=AUTH, json={"agent": "wellness", "on": False}).status_code == 200
    assert wait_until(lambda: holder_of(bridge, "vie") == read, timeout=15), holder_of(bridge, "vie")


def test_a_holder_that_cannot_be_made_leaves_its_agent_its_own_folder(bridges, fakes):
    """A holder podman refuses never stops its agent: its profile goes without it (its own /partage), logged."""
    bridge, hub, _ = isolated(bridges, fakes)
    bridge.commands.rule("podman", ["create", "--replace"], exit=125, stderr="Error: no space left on device")
    started(bridge, hub, ["vie", "wellness"])
    assert wait_until(lambda: bridge.logged("holder not made: the agent reads no other agent's folder for now, its "
                                            "own /partage only"), timeout=15)
    vie = terminal(hub, "vie")
    assert "bipagents-share-vie:/partage" in vie["docker_volumes"]
    assert not any(a.startswith("--volumes-from=") for a in vie["docker_extra_args"])
    assert not any("/lecture/" in v for v in vie["docker_volumes"])
