"""What an installer before 1.3 wrote on a Hermes the person already had, and its record: `bipinstall uninstall` still
puts it back (existing.py `restore`)."""
import json
import os
from pathlib import Path
from typing import Dict, List, Optional, Tuple

import yaml

from bipinstall.existing import (API_TOOLSET, CLARIFY, KEPT_FILES, OUR_FILES, SNAPSHOT, Existing, _child_lines, _same,
                                 keep_fixes, profile_folder, read_env, read_yaml)
from bipinstall.hermes import HUB_PROFILE, Runner, hermes_bin, hermes_home, new_key, write_env

API_DEFAULT = "hermes-api-server"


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
    tmp = path.with_name(f".{path.name}.bipagents-tmp")
    tmp.write_text(new, encoding="utf-8")
    os.chmod(tmp, path.stat().st_mode & 0o7777)
    os.replace(tmp, path)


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
