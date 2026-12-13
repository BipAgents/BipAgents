"""Diagnose a cold 1.2 pool on an explicit synthetic installer home.

No exclusion list, cleanup, switch, or input to the importer. In particular
a matching pool row is NOT an independent birth record. Both versions take
the row out before publishing the agent, keeping its id and credentials.
"""
from __future__ import annotations

import json
import re
import sqlite3
import stat
from contextlib import ExitStack
from dataclasses import dataclass, field
from pathlib import Path

from . import migration_inventory as inv

_POOL = inv._CONFIG / "spare-agents.json"
_PROFILES = inv._HUB / "profiles"
_ID = re.compile(r"agent_[a-f0-9]{8}")
_BROWSER = {"desktop_vnc", "desktop_vnc_password_file"}
_FIELDS = {"id", "key", "upload_dir_host", "upload_dir_container", "sandboxed"}


@dataclass(frozen=True)
class PoolReport:
    """Only absent/empty can be clear. No identity or credential escapes."""
    status: str
    issue: str | None
    activation_allowed: bool = field(default=False, init=False)


def _preflight(tree):
    # This separate diagnostic never feeds a filtered tree to the inventory.
    # Stop before opening a pool, profile or database on a personal layout.
    cfg = inv._CONFIG
    for name in ("existing-hermes.json", "existing-hermes-files", "existing-hermes-patches", "moved.json"):
        inv._check(not tree.info(cfg / name), "ownership")
    inv._check(not tree.info(inv.space.SPACE), "encrypted-layout")
    doc = inv.bridgeconf.tomllib.loads(tree.read(cfg / "bridge.toml").decode())
    hermes = doc.get("hermes")
    cloud = doc.get("cloud", False)
    inv._check(isinstance(hermes, dict) and hermes.get("coexist_hermes", False) is False
               and hermes.get("rust_agent", False) is False and "container_home" not in hermes
               and type(cloud) is bool and (not tree.info(cfg / "setup.json") or cloud))
    home = tree.home
    inv._check(hermes.get("home") == str(home / inv._HUB)
               and hermes.get("bin") == str(home / ".local/bin/hermes")
               and doc.get("data_dir") == str(home / inv._DATA)
               and inv._key_present(doc, "bridge_key") and doc.get("host") == "127.0.0.1"
               and type(doc.get("port")) is int and 1 < doc["port"] <= 65535
               and hermes.get("hub_url") == f'http://127.0.0.1:{doc["port"] - 1}')
    for group, key, path in (("spaces", "root", inv._SPACES), ("outbox", "db_path", inv._DATA / "bridge.db"),
                             ("browser", "root", inv._DATA / "browsers")):
        section = doc.get(group, {})
        inv._check(isinstance(section, dict) and section.get(key, str(home / path)) == str(home / path))
    inv._check(not {"start", "stop", "container_home"}.intersection(doc.get("spaces", {})))
    setup = doc.get("setup", {})
    inv._check(isinstance(setup, dict) and setup.get("file", str(home / cfg / "setup.json"))
               == str(home / cfg / "setup.json"))
    history = inv._record(tree, inv._DATA / "migrations.json")
    done = history.get("done")
    inv._check(isinstance(done, list) and all(isinstance(step, str) for step in done)
               and len(set(done)) == len(done) and inv._HUB_STEPS.issubset(done))
    inv._check("2026-12-10-rust-agent" not in done and "_rust_switch_fallback" not in history, "prior-switch")
    inv._check_updates(tree)
    # take/add, agent_prepare::change, config::update_source and cloud claims.
    pending = {"spare-agents.tmp", "agents-preparing.json", ".agents-preparing.json.bipagents-tmp",
               "claim-pending.json", "claim-recovery.json", "restoring.json"}
    for entry in tree.children(cfg):
        name = entry.casefold()
        if name in {_POOL.name, "bridge.toml"}:
            inv._check(entry == name, "identity")
        inv._check(name not in pending and not (name.startswith(".bridge.toml.") and name.endswith(".tmp")),
                   "unfinished")
    agents = doc.get("agents")
    inv._check(isinstance(agents, dict) and agents)
    for name, agent in agents.items():
        inv._check(re.fullmatch(r"[a-z0-9][a-z0-9_-]{0,63}", name) and name != "default"
                   and isinstance(agent, dict) and inv._key_present(agent, "hermes_key"), "identity")
    return doc


def _pool(tree, doc):
    info = tree.info(_POOL)
    if not info:
        return set(), False
    inv._check(stat.S_ISREG(info.st_mode) and stat.S_IMODE(info.st_mode) == 0o600, "pool-mode")
    rows = json.loads(tree.read(_POOL, 65536).decode(), object_pairs_hook=inv._unique)
    inv._check(isinstance(rows, list) and len(rows) <= 10, "pool-format")
    ids = set()
    keys = {doc["bridge_key"], *(a["hermes_key"] for a in doc["agents"].values())}
    external = False
    for row in rows:
        inv._check(isinstance(row, dict) and (row.keys() == _FIELDS or row.keys() == _FIELDS | _BROWSER)
                   and type(row["sandboxed"]) is bool, "pool-format")
        name, key = row["id"], row["key"]
        inv._check(isinstance(name, str) and _ID.fullmatch(name) and name not in ids, "pool-id")
        inv._check(name not in doc["agents"], "declared-agent")
        # token_urlsafe(32), including the two trailing zero bits. Never
        # resolve a password file, read an environment or return a key hash.
        inv._check(isinstance(key, str) and re.fullmatch(r"[a-zA-Z0-9_-]{42}[AEIMQUYcgkosw048]", key)
                   and key not in keys, "pool-key")
        ids.add(name)
        keys.add(key)
        uploads = str(tree.home / _PROFILES / name / "uploads")
        inv._check(row["upload_dir_host"] == uploads and row["upload_dir_container"] in (uploads, "/fichiers"),
                   "pool-route")
        if "desktop_vnc" in row:
            url = row["desktop_vnc"]
            match = isinstance(url, str) and re.fullmatch(r"tcp://127\.0\.0\.1:([1-9][0-9]{0,4})", url)
            password = tree.home / inv._DATA / "browsers" / name / "vnc.pass"
            inv._check(match and int(match[1]) <= 65535 and row["desktop_vnc_password_file"] == str(password),
                       "pool-route")
            external = True
        external |= row["sandboxed"] or row["upload_dir_container"] != uploads
    return ids, external


def _roots(tree, doc, pooled):
    """Account for every directory, including profiles missing from BOTH lists."""
    roots = {inv._HUB: set()}
    ports = {doc["port"], doc["port"] - 1}
    for name, agent in doc["agents"].items():
        root = inv._HUB
        hub = doc["hermes"]["hub_url"]
        if "space" in agent:
            root = inv._SPACES / name
            url = agent.get("hermes_url")
            match = isinstance(url, str) and re.fullmatch(r"http://127\.0\.0\.1:([1-9][0-9]{0,4})/p/" + name, url)
            inv._check(match and int(match[1]) <= 65535 and int(match[1]) not in ports
                       and agent["space"] == str(tree.home / root) and "hermes_home" in agent, "identity")
            ports.add(int(match[1]))
            hub = "http://127.0.0.1:" + match[1]
        profile = tree.home / root / "profiles" / name
        inv._check(not {"host_home", "hermes_root"}.intersection(agent)
                   and agent.get("hermes_url") == hub + "/p/" + name
                   and agent.get("hermes_home", str(profile)) == str(profile)
                   and agent.get("upload_dir_host") == agent.get("upload_dir_container") == str(profile / "uploads"),
                   "identity")
        roots.setdefault(root, set()).add(name)

    inv._check(tree.children(inv._SPACES) == {r.name for r in roots if r != inv._HUB}, "unknown-space")
    for root, names in roots.items():
        actual = tree.children(root / "profiles")
        expected = names | pooled if root == inv._HUB else names
        inv._check(not (actual - expected), "unlisted-profile")
        inv._check(names <= actual, "missing-agent")
        inv._check(expected == actual, "stale-pool")
        for folder in [root] + [root / "profiles" / n for n in sorted(expected)]:
            inv._check(not tree.info(folder / ".bipagents-making")
                       and not tree.info(folder / ".bipagents-unfinished"), "unfinished")
            tree.info(folder / inv.profile_guard.LOCK_FILE)
            config = tree.info(folder / "config.yaml")
            inv._check(config and stat.S_ISREG(config.st_mode) and config.st_size, "profile-config")
    return roots


def _profile(tree, folder):
    # make_spares writes a real soul and settings. Even these exact names
    # can conceal a personalization. Only inspect metadata, never infer blank.
    opaque = {"config.yaml", ".env", "SOUL.md", "bipagents-settings.json"}
    empty = {"memories", "knowledge", "uploads"}
    names = tree.children(folder)
    inv._check(opaque <= names, "incomplete-profile")
    for name in sorted(names):
        path = folder / name
        info = tree.info(path)
        inv._check(info, "changed")
        if name in empty:
            inv._check(stat.S_ISDIR(info.st_mode) and not tree.children(path), "profile-data")
        elif name in opaque or name == "profile.yaml":
            inv._check(stat.S_ISREG(info.st_mode) and info.st_size, "incomplete-profile")
            if name == ".env":
                inv._check(stat.S_IMODE(info.st_mode) == 0o600, "unsafe-entry")
        elif name == inv.profile_guard.LOCK_FILE:
            inv._check(stat.S_ISREG(info.st_mode) and not info.st_size, "profile-data")
        else:
            inv._check(name in {"state.db", "state.db-wal", "state.db-shm", "state.db-journal"}, "profile-data")


def _pin_databases(tree, roots, pooled):
    # Record every image and absence before reading the first database.
    # Otherwise a later store could change in place during the bridge read.
    paths = [inv._DATA / "bridge.db"]
    paths.extend(path for path, _, _ in inv._stores(roots))
    paths.extend(_PROFILES / name / "state.db" for name in sorted(pooled))
    for path in paths:
        tree.info(path)
        for suffix in ("-wal", "-shm", "-journal"):
            inv._check(not tree.info(path.with_name(path.name + suffix)), "journal")


def _databases(tree, roots, agents, pooled):
    # Never authorize pooled ids as bridge agents. _bridge checks all
    # single-agent columns. Device subscriptions are JSON arrays instead.
    with inv._database(tree, inv._DATA / "bridge.db") as (bridge, _):
        inv._bridge(bridge, agents)
        for raw, in bridge.execute("SELECT agent_ids FROM devices"):
            inv._check(isinstance(raw, str), "device-reference")
            ids = json.loads(raw)
            inv._check(isinstance(ids, list) and all(isinstance(n, str) and n in agents for n in ids)
                       and len(ids) == len(set(ids)), "device-reference")
        for path, _, owner in inv._stores(roots):
            with inv._database(tree, path, optional=owner is None) as (state, _):
                if state is None:
                    continue
                _, counts = inv._state(state, bridge, owner)
                # Opaque routing records may name another profile. No
                # evidence of ownership can be inferred from their payload.
                inv._check(not dict(counts)["gateway_routing"], "profile-reference")
                for table, field_name in (("sessions", "profile_name"), ("sessions", "transport_profile"),
                                          ("gateway_heartbeats", "profile")):
                    for value, in state.execute(f"SELECT {field_name} FROM {table}"):
                        inv._check(value in (None, "", owner), "profile-reference")
        for name in sorted(pooled):
            with inv._database(tree, _PROFILES / name / "state.db", optional=True) as (state, _):
                if state is not None:
                    _, counts = inv._state(state, bridge, None)
                    inv._check(not any(n for t, n in counts if t != "schema_version"), "profile-data")


def classify_spares(home: Path) -> PoolReport:
    """Lab diagnostics only. A refusal invalidates the entire observation."""
    try:
        with ExitStack() as stack:
            inv._check(isinstance(home, Path), "ownership")
            tree = inv._Tree(home, stack)
            doc = _preflight(tree)
            pooled, external = _pool(tree, doc)
            roots = _roots(tree, doc, pooled)
            if not pooled:
                # The only clear cases must pass the actual unmodified guards.
                inv._check(inv._managed_config(tree) is not None)
                inv._check(inv._layout(tree, doc) == roots, "identity")
            for name in sorted(pooled):
                _profile(tree, _PROFILES / name)
            _pin_databases(tree, roots, pooled)
            _databases(tree, roots, doc["agents"], pooled)
            if pooled:
                place = doc.get("place", {})
                inv._check(isinstance(place, dict), "pool-policy")
                wanted = place.get("spare_agents", 3 if doc.get("cloud") else 0)
                inv._check(type(wanted) is int and len(pooled) <= wanted <= 10, "pool-policy")
                inv._check(not external, "external-resources")
                result = PoolReport("uncertain", "unproven-provenance")
            else:
                result = PoolReport("empty" if tree.info(_POOL) else "absent", None)
            tree.recheck()
            # A pinned directory alone would miss replacement of the home
            # or one of its ancestors while its old descriptor remains live.
            current = inv._Tree(home, stack)
            inv._check(inv._stamp(current.owner) == inv._stamp(tree.owner), "changed")
            return result
    except inv._Refusal as exc:
        return PoolReport("uncertain", exc.args[0])
    except sqlite3.Error:
        return PoolReport("uncertain", "database")
    except (OSError, ValueError, OverflowError, RecursionError, MemoryError):
        return PoolReport("uncertain", "unreadable")
