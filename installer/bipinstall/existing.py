"""BipAgents on a Hermes the person already has: their model, tools, platforms (Telegram…), agents, memory and
conversations stay as they are.

What is read: the version, the profiles, the local API (on or off, its port and key), each profile's terminal (a
sandbox or this machine), the model (shown only), how the gateway runs. What is changed, and written down in
`~/.config/bipagents/existing-hermes.json` so `bipinstall uninstall` puts it back:

- the local API of the gateway, when it is off: on, on 127.0.0.1, on this install's port, with a new key;
- each profile shown in the app gets its own key when it has none (the multiplex gateway serves it at /p/<profile>/);
- each shown profile's tools for the app (its API toolset, `platform_toolsets.api_server`) get `clarify`, the
  agent's questions, one line of its config.yaml (test of 1/12, G1);
- nothing else: no model, terminal, other tools or personality is touched. The bridge, once running, adds only its tools'
  entry (`mcp_servers.bipagents`) to the shown profiles but the main one (profile_files.rs hands_off), and
  `bipinstall uninstall` puts each file back byte for byte from the copies taken here (clean_profiles).
"""
from __future__ import annotations

import json
import re
import subprocess
from dataclasses import dataclass, field
from pathlib import Path
from typing import Dict, List, Optional, Tuple

import yaml

from .hermes import HUB_PROFILE, UNFINISHED, Runner, hermes_bin, hermes_checkout, hermes_home, new_key, write_env

SANDBOX_BACKENDS = ("docker", "singularity", "modal", "daytona", "ssh", "vercel")
RECORD = "existing-hermes.json"


@dataclass
class Profile:
    name: str                    # "default" for the main profile
    api_key: Optional[str]       # its own API_SERVER_KEY, if it has one
    terminal: str                # terminal.backend
    description: str = ""

    @property
    def sandboxed(self) -> bool:
        return self.terminal in SANDBOX_BACKENDS


@dataclass
class Existing:
    home: Path
    version: str
    commit: Optional[str]
    multiplex: bool              # this Hermes serves several profiles under /p/<profile>/
    api_enabled: bool
    api_host: Optional[str]
    api_port: Optional[int]
    profiles: List[Profile] = field(default_factory=list)
    model: str = ""
    gateway: str = "stopped"     # "service" | "manual" | "stopped"

    @property
    def main(self) -> Profile:
        return next(p for p in self.profiles if p.name == HUB_PROFILE)

    @property
    def protected(self) -> bool:
        """Every profile's tools run in a sandbox: none can read the bridge's files (its keys, the vault)."""
        return all(p.sandboxed for p in self.profiles)


def read_env(path: Path) -> Dict[str, str]:
    values: Dict[str, str] = {}
    try:
        lines = path.read_text(encoding="utf-8").splitlines()
    except OSError:
        return values
    for line in lines:
        line = line.strip()
        if line and not line.startswith("#") and "=" in line:
            key, _, value = line.partition("=")
            values[key.strip().removeprefix("export ").strip()] = value.strip().strip('"').strip("'")
    return values


def read_yaml(path: Path) -> dict:
    try:
        data = yaml.safe_load(path.read_text(encoding="utf-8"))
    except (OSError, yaml.YAMLError):
        return {}
    return data if isinstance(data, dict) else {}


def _profile(name: str, folder: Path) -> Profile:
    config = read_yaml(folder / "config.yaml")
    terminal = str((config.get("terminal") or {}).get("backend") or "local")
    meta = read_yaml(folder / "profile.yaml")
    return Profile(name=name, api_key=read_env(folder / ".env").get("API_SERVER_KEY") or None, terminal=terminal,
                   description=str(meta.get("description") or ""))


def _run(args: List[str]) -> str:
    try:
        return subprocess.run(args, capture_output=True, text=True, timeout=30).stdout
    except (OSError, subprocess.SubprocessError):
        return ""


def gateway_state(run=_run) -> str:
    """How this person's gateway runs: their service (systemd user unit or LaunchAgent written by `hermes gateway
    install`), a process of theirs started by hand, or not at all. (`hermes gateway status` also counts other
    accounts' gateways on the machine.)"""
    import os
    units = list((Path.home() / ".config" / "systemd" / "user").glob("hermes-gateway*.service"))
    agents = list((Path.home() / "Library" / "LaunchAgents").glob("ai.hermes.gateway*.plist"))
    if units or agents:
        return "service"
    found = run(["pgrep", "-u", str(os.getuid()), "-f", "hermes.*gateway run"])
    return "manual" if found.strip() else "stopped"


def detect_existing(home: Optional[Path] = None, run=_run) -> Optional["Existing"]:
    """The person's Hermes, or None when there is none to keep."""
    home = home or hermes_home()
    if not Path(hermes_bin()).exists() or not (home / "config.yaml").exists():
        return None
    if (home / UNFINISHED).exists():
        return None   # the Hermes an earlier run of this installer started and did not finish
    env = read_env(home / ".env")
    config = read_yaml(home / "config.yaml")
    version = (run([hermes_bin(), "--version"]).splitlines() or ["?"])[0].strip()
    commit = _run(["git", "-C", str(hermes_checkout()), "rev-parse", "--short=9", "HEAD"]).strip() or None
    defaults = hermes_checkout() / "hermes_cli" / "config_defaults.py"
    multiplex = defaults.exists() and "multiplex_profiles" in defaults.read_text(encoding="utf-8", errors="replace")
    profiles = [_profile(HUB_PROFILE, home)]
    for folder in sorted((home / "profiles").iterdir()) if (home / "profiles").is_dir() else []:
        if (folder / "config.yaml").exists():
            profiles.append(_profile(folder.name, folder))
    gateway = gateway_state(run)
    model = config.get("model") or {}
    port = env.get("API_SERVER_PORT", "")
    return Existing(home=home, version=version, commit=commit, multiplex=multiplex,
                    api_enabled=env.get("API_SERVER_ENABLED", "").lower() == "true",
                    api_host=env.get("API_SERVER_HOST") or None, api_port=int(port) if port.isdigit() else None,
                    profiles=profiles, gateway=gateway,
                    model=str(model.get("default") or model.get("model") or "") if isinstance(model, dict) else str(model))


def plan_changes(existing: Existing, shown: List[str], port: int) -> List[Tuple[str, str, str, Optional[str]]]:
    """(profile, key, new value, value before or None) for each setting to write, nothing else."""
    changes: List[Tuple[str, str, str, Optional[str]]] = []
    env = read_env(existing.home / ".env")
    if not existing.api_enabled:
        for key, value in (("API_SERVER_ENABLED", "true"), ("API_SERVER_HOST", "127.0.0.1"),
                           ("API_SERVER_PORT", str(port))):
            changes.append((HUB_PROFILE, key, value, env.get(key)))
    if not existing.main.api_key:
        changes.append((HUB_PROFILE, "API_SERVER_KEY", new_key(), None))
    for profile in existing.profiles:
        if profile.name in shown and profile.name != HUB_PROFILE and not profile.api_key:
            changes.append((profile.name, "API_SERVER_KEY", new_key(), None))
    return changes


# The files of a profile BipAgents may change (the installer: the .env's API lines; the bridge: its tools' entry in
# config.yaml), kept as they were before (SNAPSHOT/<profile>/) so uninstalling puts them back byte for byte.
KEPT_FILES = ("config.yaml", ".env", "SOUL.md")
SNAPSHOT = "existing-hermes-files"
# What BipAgents adds to a profile and takes out again when uninstalled (files or folders, relative to the profile):
# the bridge's tools' entries, settings record, lock, temporary files, and what older bridges wrote (styled documents
# skills, Hermes' config backups of its `config set`s, the prompt-cache day file of patch 0023).
OUR_SERVERS = ("bipagents", "bipagents_checkout", "bipagents_files")
OUR_FILES = ("bipagents-settings.json", ".bipagents-profile.lock", "skills/.bipagents-style-skills.json",
             "skills/docs-styles", "skills/slides-styles", "memories/.prompt-day.json")
OUR_ENV = ("API_SERVER_ENABLED", "API_SERVER_HOST", "API_SERVER_PORT", "API_SERVER_KEY", "TERMINAL_DOCKER_VOLUMES")
BLOCK = re.compile(r"\n*<!-- bipagents:([\w-]+) -->.*?<!-- /bipagents:\1 -->[ \t]*\n?", re.S)


def profile_folder(home: Path, profile: str) -> Path:
    return home if profile == HUB_PROFILE else home / "profiles" / profile


def snapshot(home: Path, profiles: List[str], into: Path) -> dict:
    """Each profile's files as they are now (KEPT_FILES copied, 0600) and the Hermes config backups already there:
    what uninstalling compares with."""
    kept: dict = {}
    for profile in profiles:
        folder = profile_folder(home, profile)
        target = into / profile
        target.mkdir(parents=True, exist_ok=True, mode=0o700)
        files = []
        for name in KEPT_FILES:
            if (folder / name).is_file():
                (target / name).write_bytes((folder / name).read_bytes())
                (target / name).chmod(0o600)
                files.append(name)
        backups = folder / "backups" / "config"
        kept[profile] = {"files": files, "backups": sorted(p.name for p in backups.iterdir()) if backups.is_dir() else [],
                         "had": [rel for rel in OUR_FILES if (folder / rel).exists()]}
    return kept


# The app's question card: Hermes' `clarify` tool, which its API toolset leaves out. Added to each shown profile's API
# toolset as one line (hermes.py CLARIFY_ON on a fresh install; test of 1/12, G1): Hermes' own `tools enable` writes
# every toolset and a quarter of its defaults into the file, and its `tools disable` drops comments on the way back.
API_TOOLSET = "api_server"
API_DEFAULT = "hermes-api-server"
CLARIFY = "clarify"
NOT_OURS = object()   # a profile whose API toolset BipAgents didn't touch


def _child_lines(text: str, top: str, child: str, value: Optional[str], drop_empty: bool = False) -> Optional[str]:
    """`text` with `top.child` set to the one-line YAML `value` (None: its lines taken out, and `top` itself when
    `drop_empty` and nothing is left under it), every other line as it is, comments included. None when `top` is
    written in a way this doesn't edit line by line (a flow mapping): the caller then writes the document whole."""
    lines = text.splitlines(keepends=True)
    indent = lambda line: len(line) - len(line.lstrip(" "))
    blank = lambda line: not line.strip()
    comment = lambda line: line.lstrip().startswith("#")
    key = re.compile(rf"^{re.escape(top)}\s*:(.*)$")
    at = next((i for i, line in enumerate(lines) if key.match(line.rstrip("\r\n"))), None)
    if at is None:
        if value is None:
            return text
        if lines and not lines[-1].endswith("\n"):
            lines[-1] += "\n"
        return "".join(lines) + f"{top}:\n  {child}: {value}\n"
    rest = key.match(lines[at].rstrip("\r\n")).group(1).split(" #")[0].strip()
    if rest:
        if rest not in ("{}", "null", "~"):
            return None
        if value is None:
            return text
        lines[at] = f"{top}:\n  {child}: {value}\n"
        return "".join(lines)

    def block_end() -> int:
        end = next((i for i in range(at + 1, len(lines)) if not blank(lines[i]) and indent(lines[i]) == 0), len(lines))
        while end > at + 1 and blank(lines[end - 1]):
            end -= 1
        return end
    end = block_end()
    spaces = next((indent(line) for line in lines[at + 1:end] if not blank(line) and not comment(line)), 2)
    own = re.compile(rf"^ {{{spaces}}}{re.escape(child)}\s*:")
    start = next((i for i in range(at + 1, end) if own.match(lines[i])), None)
    if start is None:
        if value is None:
            return text
        if not lines[end - 1].endswith("\n"):
            lines[end - 1] += "\n"
        lines.insert(end, f"{' ' * spaces}{child}: {value}\n")
        return "".join(lines)
    stop = next((i for i in range(start + 1, end) if not blank(lines[i]) and (
        indent(lines[i]) < spaces or (indent(lines[i]) == spaces and not lines[i].lstrip().startswith("- ")))), end)
    while stop > start + 1 and blank(lines[stop - 1]):
        stop -= 1
    lines[start:stop] = [] if value is None else [f"{' ' * spaces}{child}: {value}\n"]
    if value is None and drop_empty and not any(not blank(line) and not comment(line)
                                                for line in lines[at + 1:block_end()]):
        del lines[at]   # its comments stay, as comments
    return "".join(lines)


def _same(a, b) -> bool:
    return (a or {}) == (b or {})


def clarify_plan(profiles: List[str]) -> Dict[str, dict]:
    """The shown profiles whose API toolset lacks `clarify`, with what it was (to put back when uninstalled)."""
    plan: Dict[str, dict] = {}
    for profile in profiles:
        data = read_yaml(profile_folder(hermes_home(), profile) / "config.yaml")
        toolsets = data.get("platform_toolsets")
        api = toolsets.get(API_TOOLSET) if isinstance(toolsets, dict) else None
        if isinstance(api, list) and CLARIFY in api:
            continue
        if api is not None and not isinstance(api, list):
            continue   # a shape of their own: left as it is
        plan[profile] = {"had": isinstance(toolsets, dict), API_TOOLSET: api}
    return plan


def add_clarify(runner: Runner, profile: str, was: dict) -> None:
    """`clarify` in the profile's API toolset, one line of its config.yaml; Hermes' own command when the file is
    written in a way this doesn't edit line by line."""
    path = profile_folder(hermes_home(), profile) / "config.yaml"
    runner.log.append(f"add {CLARIFY} to the app's tools in {path}")
    if runner.dry:
        return
    text = path.read_text(encoding="utf-8") if path.is_file() else ""
    items = list(was[API_TOOLSET] or [API_DEFAULT]) + [CLARIFY]
    data = yaml.safe_load(text) if text else {}
    expected = dict(data or {})
    expected["platform_toolsets"] = {**(expected.get("platform_toolsets") or {}), API_TOOLSET: items}
    new = _child_lines(text, "platform_toolsets", API_TOOLSET, "[" + ", ".join(items) + "]")
    try:
        fits = new is not None and _same(yaml.safe_load(new), expected)
    except yaml.YAMLError:
        fits = False
    if not fits:
        runner.run([hermes_bin()] + ([] if profile == HUB_PROFILE else ["-p", profile])
                   + ["tools", "enable", CLARIFY, "--platform", API_TOOLSET])
        return
    import os
    tmp = path.with_name(f".{path.name}.bipagents-tmp")
    tmp.write_text(new, encoding="utf-8")
    os.chmod(tmp, path.stat().st_mode & 0o7777)
    os.replace(tmp, path)


def _without_ours(data, clarify=NOT_OURS) -> dict:
    """A profile's config without what BipAgents added: its tools' entries, and `clarify` in the API toolset when it
    added it (`clarify`: what that toolset was, clarify_plan)."""
    data = dict(data) if isinstance(data, dict) else {}
    servers = data.get("mcp_servers")
    if isinstance(servers, dict):
        servers = {k: v for k, v in servers.items() if k not in OUR_SERVERS}
        if servers:
            data["mcp_servers"] = servers
        else:
            data.pop("mcp_servers")
    toolsets = data.get("platform_toolsets")
    if clarify is not NOT_OURS and isinstance(toolsets, dict) and CLARIFY in (toolsets.get(API_TOOLSET) or []):
        toolsets = dict(toolsets)
        if clarify.get(API_TOOLSET) is None:
            toolsets.pop(API_TOOLSET)
        else:
            toolsets[API_TOOLSET] = list(clarify[API_TOOLSET])
        if toolsets or clarify.get("had"):
            data["platform_toolsets"] = toolsets
        else:
            data.pop("platform_toolsets")
    return data


def _ours_out_of_text(text: str, now: dict, clarify) -> Optional[str]:
    """The text of a config changed since with only what BipAgents added taken out, every other line as it is
    (G8: written whole, the person's comments went); None when it can't be done line by line."""
    for name in OUR_SERVERS:
        if isinstance(now.get("mcp_servers"), dict) and name in now["mcp_servers"]:
            text = _child_lines(text, "mcp_servers", name, None, drop_empty=True)
            if text is None:
                return None
    theirs = _without_ours(now, clarify)
    if clarify is not NOT_OURS and theirs.get("platform_toolsets") != now.get("platform_toolsets"):
        before = clarify.get(API_TOOLSET)
        text = _child_lines(text, "platform_toolsets", API_TOOLSET,
                            None if before is None else "[" + ", ".join(before) + "]",
                            drop_empty=not clarify.get("had"))
        if text is None:
            return None
    try:
        return text if _same(yaml.safe_load(text), theirs) else None
    except yaml.YAMLError:
        return None


def _strip_blocks(text: str) -> str:
    return BLOCK.sub("\n", text)


def _put_back_config(path: Path, before: Optional[bytes], runner: Runner, clarify=NOT_OURS) -> None:
    if not path.is_file():
        return
    now = read_yaml(path)
    if before is not None:
        try:
            was = yaml.safe_load(before.decode("utf-8")) or {}
        except (UnicodeDecodeError, yaml.YAMLError):
            was = None
        if was is not None and _without_ours(now, clarify) == _without_ours(was):
            if path.read_bytes() != before:
                runner.log.append(f"put back {path} as it was")
                if not runner.dry:
                    path.write_bytes(before)
            return
    theirs = _without_ours(now, clarify)
    if theirs != now:   # changed since: only ours taken out, the rest of the file as it is
        runner.log.append(f"remove BipAgents' lines from {path}")
        if not runner.dry:
            text = _ours_out_of_text(path.read_text(encoding="utf-8"), now, clarify)
            path.write_text(text if text is not None else yaml.safe_dump(theirs, allow_unicode=True, sort_keys=False),
                            encoding="utf-8")


def _put_back_soul(path: Path, before: Optional[bytes], runner: Runner) -> None:
    if not path.is_file():
        return
    text = path.read_text(encoding="utf-8", errors="replace")
    stripped = _strip_blocks(text)
    if before is not None and stripped.rstrip() == before.decode("utf-8", "replace").rstrip():
        if path.read_bytes() != before:
            runner.log.append(f"put back {path} as it was")
            if not runner.dry:
                path.write_bytes(before)
    elif stripped != text:
        runner.log.append(f"take the bridge's blocks out of {path}")
        if not runner.dry:
            path.write_text(stripped.rstrip() + "\n", encoding="utf-8")


def _put_back_env(path: Path, before: Optional[bytes], runner: Runner) -> None:
    if not path.is_file() or before is None:
        return
    def theirs(values: Dict[str, str]) -> Dict[str, str]:
        return {k: v for k, v in values.items() if k not in OUR_ENV}
    was_file = path.with_name(".env.bipagents-before")
    try:
        was_file.write_bytes(before)
        was = read_env(was_file)
    finally:
        was_file.unlink(missing_ok=True)
    now = read_env(path)
    ours_before = {k: v for k, v in was.items() if k in OUR_ENV}
    if theirs(now) == theirs(was) and path.read_bytes() != before:
        runner.log.append(f"put back {path} as it was")
        if not runner.dry:
            path.write_bytes(before)
    elif "TERMINAL_DOCKER_VOLUMES" in now and "TERMINAL_DOCKER_VOLUMES" not in ours_before:
        runner.log.append(f"take TERMINAL_DOCKER_VOLUMES out of {path}")
        if not runner.dry:
            lines = path.read_text(encoding="utf-8").splitlines(keepends=True)
            path.write_text("".join(l for l in lines if not l.strip().removeprefix("export ").startswith(
                "TERMINAL_DOCKER_VOLUMES=")), encoding="utf-8")


def clean_profiles(runner: Runner, home: Path, data: dict, snapshots: Optional[Path]) -> None:
    """Every profile put back as before BipAgents (`bipinstall uninstall`, after the bridge stopped): the files it
    changed byte for byte when nothing else changed in them meanwhile (else only what BipAgents added taken out),
    and the files and folders it added removed. A record of an older install (no snapshot): every profile cleaned of
    what BipAgents adds."""
    import shutil
    kept = data.get("snapshot")
    if kept is None:
        names = [HUB_PROFILE] + (sorted(p.name for p in (home / "profiles").iterdir() if p.is_dir())
                                 if (home / "profiles").is_dir() else [])
        kept = {name: {"files": [], "backups": None, "had": []} for name in names}
    for profile, info in kept.items():
        folder = profile_folder(home, profile)
        if not folder.is_dir():
            continue
        def before(name: str) -> Optional[bytes]:
            path = (snapshots / profile / name) if snapshots else None
            return path.read_bytes() if path is not None and name in info.get("files", []) and path.is_file() else None
        _put_back_config(folder / "config.yaml", before("config.yaml"), runner,
                         (data.get("clarify") or {}).get(profile, NOT_OURS))
        _put_back_soul(folder / "SOUL.md", before("SOUL.md"), runner)
        _put_back_env(folder / ".env", before(".env"), runner)
        for rel in OUR_FILES:
            target = folder / rel
            if rel in info.get("had", []) or not (target.exists() or target.is_symlink()):
                continue
            runner.log.append(f"remove {target}")
            if not runner.dry:
                shutil.rmtree(target) if target.is_dir() and not target.is_symlink() else target.unlink()
        backups = folder / "backups" / "config"
        if info.get("backups") is not None and backups.is_dir():   # Hermes' backups of our `config set`s
            for extra in sorted(set(p.name for p in backups.iterdir()) - set(info["backups"])):
                runner.log.append(f"remove {backups / extra}")
                if not runner.dry:
                    (backups / extra).unlink()
            for empty in (backups, backups.parent):
                if not runner.dry and not info["backups"] and empty.is_dir() and not any(empty.iterdir()):
                    empty.rmdir()
        for leftover in folder.glob(".*.bipagents-tmp"):
            if not runner.dry:
                leftover.unlink(missing_ok=True)


# BipAgents' fixes in the person's Hermes code. Taken back off only when that code is still exactly what they made of
# it: `hermes update` takes them off by itself (and may stop half-way on them, leaving the files they added), and a
# newer Hermes may have one of them in its own code (0030 in v0.23.5), whose reverse then « applies » and deletes
# Hermes' own lines (test of 1/12, B1). Copies of the patches as they went on are kept beside the record (FIXES/), so
# a later BipAgents changing a patch file doesn't change what comes off.
FIXES = "existing-hermes-patches"


def keep_fixes(record_dir: Path, patched: List[str], fresh: Optional[List[str]] = None) -> None:
    """Copies of the patches on the person's Hermes (`patched`): the ones just put on (`fresh`, all by default) as
    they are now, the others as they were copied when they went on; copies of patches no longer on removed."""
    folder = record_dir / FIXES
    folder.mkdir(parents=True, exist_ok=True, mode=0o700)
    fresh_names = {Path(p).name for p in (patched if fresh is None else fresh)}
    names = set()
    for path in patched:
        source, copy = Path(path), folder / Path(path).name
        names.add(source.name)
        if (source.name in fresh_names or not copy.is_file()) and source.is_file():
            copy.write_bytes(source.read_bytes())
            copy.chmod(0o600)
    for stale in folder.glob("*.patch"):
        if stale.name not in names:
            stale.unlink()


@dataclass
class FixesState:
    """Where BipAgents' fixes stand in Hermes' code, file by file (the files they touch)."""
    checkout: Path
    head: Dict[str, Optional[bytes]]     # Hermes' own version (HEAD), None: not in it
    disk: Dict[str, Optional[bytes]]     # as it is now
    intact: bool                         # exactly Hermes' version with every fix on, as they went on
    leftovers: List[str]                 # files the fixes added, not Hermes', still as the fixes made them
    differ: List[str]                    # Hermes' own files that aren't its version (fixes still on, or edits)
    missing: List[str] = field(default_factory=list)   # recorded fixes with no file left to check them against


def _git_bytes(checkout: Path, *args: str) -> Optional[bytes]:
    found = subprocess.run(["git", "-C", str(checkout), *args], capture_output=True)
    return found.stdout if found.returncode == 0 else None


def _touched(checkout: Path, patches: List[Path]) -> List[str]:
    paths: List[str] = []
    for patch in patches:
        listed = subprocess.run(["git", "-C", str(checkout), "apply", "--numstat", str(patch)], capture_output=True,
                                text=True).stdout
        paths += [line.split("\t", 2)[2] for line in listed.splitlines() if line.count("\t") >= 2]
    return list(dict.fromkeys(paths))


def _with_fixes(start: Dict[str, Optional[bytes]], patches: List[Path],
                only: Optional[List[str]] = None) -> Tuple[Dict[str, Optional[bytes]], bool]:
    """The files `start` with the patches put on in order, in a folder of their own (nothing of Hermes' checkout is
    touched); `only`: just those paths of each patch. Returns them, and whether every patch went on."""
    import tempfile
    with tempfile.TemporaryDirectory(prefix="bipagents-fixes-") as folder:
        root = Path(folder)
        subprocess.run(["git", "init", "-q", str(root)], capture_output=True)
        for path, data in start.items():
            if data is not None:
                (root / path).parent.mkdir(parents=True, exist_ok=True)
                (root / path).write_bytes(data)
        every = True
        include = [f"--include={p}" for p in only] if only is not None else []
        for patch in patches:
            if subprocess.run(["git", "-C", str(root), "apply", *include, str(patch)], capture_output=True).returncode:
                every = False
        return {p: (root / p).read_bytes() if (root / p).is_file() else None for p in start}, every


def _as_put_on(checkout: Path, patches: List[Path], paths: List[str]) -> Optional[Dict[str, Optional[bytes]]]:
    """The files `paths` of HEAD with the patches put on as the installer and `hermes-update` put them
    (hermes.apply_fitting: as is, else merged from the blobs of the person's checkout, 3-way), in a temporary worktree
    of it, removed after (as update.fitting). None when one doesn't go on (review of 1/12: a fix put back by a 3-way
    merge wasn't recognised, and the uninstall left them all)."""
    import shutil
    import tempfile
    from .hermes import apply_fitting
    folder = Path(tempfile.mkdtemp(prefix="bipagents-fixes-"))
    copy = folder / "copy"
    git = lambda *a: subprocess.run(["git", "-C", str(checkout), *a], capture_output=True)
    try:
        if git("worktree", "add", "--detach", "--force", str(copy), "HEAD").returncode != 0:
            return None
        runner = Runner()
        if any(apply_fitting(runner, copy, [patch]) is None for patch in patches):
            return None
        return {p: (copy / p).read_bytes() if (copy / p).is_file() else None for p in paths}
    finally:
        git("worktree", "remove", "--force", str(copy))
        shutil.rmtree(folder, ignore_errors=True)


def fixes_state(data: dict, record_dir: Optional[Path]) -> Optional[FixesState]:
    """BipAgents' fixes recorded as on this Hermes (`patched`, the copies kept beside the record when there are), and
    where they stand now; None when none was put on."""
    names = data.get("patched") or []
    if not names:
        return None
    checkout = hermes_checkout()
    copies = record_dir / FIXES if record_dir else None
    patches = [copies / Path(n).name if copies and (copies / Path(n).name).is_file() else Path(n) for n in names]
    missing = [Path(n).name for n, p in zip(names, patches) if not p.is_file()]
    patches = [p for p in patches if p.is_file()]
    paths = _touched(checkout, patches)
    head = {p: _git_bytes(checkout, "cat-file", "blob", f"HEAD:{p}") for p in paths}
    disk = {p: (checkout / p).read_bytes() if (checkout / p).is_file() else None for p in paths}
    after, every = _with_fixes(head, patches)
    intact = bool(paths) and every and not missing and all(disk[p] == after[p] for p in paths)
    differ = [p for p in paths if head[p] is not None and disk[p] != head[p]]
    if paths and differ and not missing and not intact:   # put back by a 3-way merge (`hermes-update` past the pin)
        replayed = _as_put_on(checkout, patches, paths)
        intact = replayed is not None and all(disk[p] == replayed[p] for p in paths)
    added = [p for p in paths if head[p] is None]
    made, _ = _with_fixes({p: None for p in added}, patches, only=added) if added else ({}, True)
    return FixesState(checkout=checkout, head=head, disk=disk, intact=intact,
                      leftovers=[p for p in added if disk[p] is not None and disk[p] == made.get(p)],
                      differ=differ, missing=missing)


def _remove_added(runner: Runner, state: FixesState, paths: List[str]) -> None:
    for rel in paths:
        target = state.checkout / rel
        runner.log.append(f"remove {target}")
        if runner.dry:
            continue
        target.unlink(missing_ok=True)
        parent = target.parent
        while parent != state.checkout and parent.is_dir() and not any(parent.iterdir()):
            parent.rmdir()   # a folder only the fixes had made
            parent = parent.parent


def put_back_code(runner: Runner, data: dict, record_dir: Optional[Path]) -> Optional[str]:
    """Hermes' code without BipAgents' fixes (uninstall): every file back to Hermes' own version when the code is
    exactly what the fixes made of it. Otherwise nothing of Hermes' own files is touched, and what to tell the person
    is returned: only the files the fixes added, still as they made them, are taken out, and only when no Hermes file
    carries a fix any more (Hermes updated itself: they would be left over)."""
    state = fixes_state(data, record_dir)
    if state is None:
        return None
    if state.intact:
        for rel in state.disk:
            if state.head[rel] is None:
                _remove_added(runner, state, [rel])
            elif state.disk[rel] != state.head[rel]:
                runner.log.append(f"put back {state.checkout / rel} (Hermes' own version)")
                if not runner.dry:
                    (state.checkout / rel).write_bytes(state.head[rel])
        return None
    if state.missing:
        return (f"Fixes {', '.join(m[:4] for m in state.missing)} can't be checked (files gone): Hermes' code left as "
                f"is (git -C {state.checkout} status).")
    if state.differ:
        shown = ", ".join(state.differ[:4]) + (f" and {len(state.differ) - 4} more" if len(state.differ) > 4 else "")
        return f"BipAgents' fixes stay in Hermes' code (it changed since): {shown} (git -C {state.checkout} diff)."
    _remove_added(runner, state, state.leftovers)
    return ("Hermes was updated without BipAgents' fixes: code left as is"
            + (f" ({len(state.leftovers)} leftover file(s) removed)." if state.leftovers else "."))


def settle_fixes(runner: Runner, record: Path) -> Optional[str]:
    """After Hermes updated itself (`hermes update` takes BipAgents' fixes off, and stops on those that clash with its
    new version, leaving the files they added): those files taken out, and the fixes no longer counted as on, so
    `bipagents hermes-update --fixes-only` offers them again. What to tell the person, None when nothing changed."""
    try:
        data = json.loads(record.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    state = fixes_state(data, record.parent)
    if state is None or state.intact or state.differ or state.missing:
        return None
    _remove_added(runner, state, state.leftovers)
    if not runner.dry:
        data["patched"] = []
        record.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
        keep_fixes(record.parent, [])
    return ("Hermes was updated without BipAgents' fixes"
            + (f" ({len(state.leftovers)} leftover file(s) removed)" if state.leftovers else "")
            + ". Put them back: bipagents hermes-update --fixes-only")


def apply_changes(runner: Runner, changes: List[Tuple[str, str, str, Optional[str]]], record: Path,
                  gateway: str, patched: Optional[List[str]] = None, declined: Optional[List[str]] = None,
                  profiles: Optional[List[str]] = None, clarify: Optional[Dict[str, dict]] = None) -> None:
    """Writes them through Hermes' own `config set`, after noting what to put back: the settings, the patches
    applied to its code, how the gateway ran, the fixes the person refused (not offered again by updates), each
    shown profile's files as they were (`profiles`, with the main one: snapshot), and the API toolsets given
    `clarify` (clarify_plan: what they were)."""
    runner.log.append(f"write {record}")
    if not runner.dry:
        record.parent.mkdir(parents=True, exist_ok=True)
        shown = list(dict.fromkeys([HUB_PROFILE] + list(profiles or [])))
        kept = snapshot(hermes_home(), shown, record.parent / SNAPSHOT)
        record.write_text(json.dumps({"preexisting": True, "gateway": gateway, "patched": patched or [],
                                      "declined": sorted(declined or []), "snapshot": kept,
                                      "clarify": clarify or {}, "restore": [
            {"profile": p, "key": k, "before": before} for p, k, _, before in changes]}, indent=2) + "\n",
                          encoding="utf-8")
        record.chmod(0o600)   # the values before may include a key
        keep_fixes(record.parent, patched or [])
    for profile, was in (clarify or {}).items():
        add_clarify(runner, profile, was)
    for profile, key, value, _ in changes:
        if key == "API_SERVER_KEY":   # a key: in the profile's .env, never on a command line (audit 11/11, BV-6)
            write_env(runner, profile, key, value)
            continue
        args = [hermes_bin()] + ([] if profile == HUB_PROFILE else ["-p", profile]) + ["config", "set", key, value]
        runner.run(args)


def restore(runner: Runner, record: Path, notes: Optional[List[str]] = None) -> Optional[dict]:
    """`bipinstall uninstall` on a Hermes that was there before: only our settings are undone, and our fixes taken
    off its code when it is still what they made of it (put_back_code; else `notes` says why not). Returns what was
    recorded (None: Hermes came with BipAgents)."""
    try:
        data = json.loads(record.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    for item in data.get("restore", []):
        profile = [] if item["profile"] == HUB_PROFILE else ["-p", item["profile"]]
        if item.get("before") is None:
            runner.run([hermes_bin()] + profile + ["config", "unset", item["key"]], check=False)
        elif item["key"] == "API_SERVER_KEY":   # the key of before: in the .env too, never on a command line (BV-6)
            write_env(runner, item["profile"], item["key"], item["before"])
        else:
            runner.run([hermes_bin()] + profile + ["config", "set", item["key"], item["before"]], check=False)
    said = put_back_code(runner, data, record.parent)
    if said and notes is not None:
        notes.append(said)
    if data.get("preexisting") and not data.get("coexist"):
        clean_profiles(runner, hermes_home(), data, record.parent / SNAPSHOT)
    return data if data.get("preexisting") else None


def key_of(existing: Existing, changes, profile: str) -> Optional[str]:
    """The key the app uses for a profile: the one it had, or the one just given."""
    for name, key, value, _ in changes:
        if name == profile and key == "API_SERVER_KEY":
            return value
    found = next((p for p in existing.profiles if p.name == profile), None)
    return found.api_key if found else None


def same_version(existing: Existing, wanted: str) -> bool:
    return bool(existing.commit and wanted and (existing.commit.startswith(wanted) or wanted.startswith(existing.commit)))


def bridge_writes(shown: List[str]) -> Optional[str]:
    """What the bridge itself writes, once it runs, in the shown profiles other than the main one: only its tools'
    entry (profile_files.rs hands_off, Alex 12/11 « mains propres »), said before « Ready to go? »."""
    others = [profile_label(p) for p in shown if p != HUB_PROFILE]
    if not others:
        return None
    return (f"{', '.join(others)}: one entry in their config.yaml, the app's tools (mcp_servers.bipagents). Their "
            "personality,\n    thinking level, tools and scheduled jobs stay as they are.")


def profile_label(name: str) -> str:
    return re.sub(r"[-_]+", " ", name).strip().title() if name != HUB_PROFILE else "Hermes"
