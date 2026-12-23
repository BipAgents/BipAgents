"""Private, offline observation of a *cold* 1.2 installer layout, never a switch decision.

No ambient home, launcher, lock, recovery, SQLite file connection or CLI. Even a
complete observation still needs a coherent backup and independent ownership,
quiescence and import checks. Never pass the result to the synthetic lab driver.
"""
from __future__ import annotations

import hashlib
import json
import os
import re
import sqlite3
import stat
from contextlib import ExitStack, closing, contextmanager
from dataclasses import dataclass, field
from pathlib import Path

from . import bridgeconf, profile_guard, space

_CONFIG = Path(".config/bipagents")
_DATA = space.SPACE.parent
_HUB = Path(".hermes")
_SPACES = _DATA / "spaces"
# Both installer versions mark these on a fresh install. Bridge-only
# migrations, a missing existing-hermes.json or a CLI alone prove nothing.
_HUB_STEPS = {"2026-11-13-hub-key", "2026-11-24-hub-runs-16", "2026-12-10-hermes-installs-off"}
_MAX_DB = 128 * 1024 * 1024


@dataclass(frozen=True)
class Source:
    kind: str  # bridge, hub, project, hub_gateway or project_gateway
    size: int
    sha256: str = field(repr=False)
    schema: int | None
    counts: tuple[tuple[str, int], ...]


@dataclass(frozen=True)
class Inventory:
    origin: str  # managed, personal, uncertain
    issue: str | None
    sources: tuple[Source, ...] | None = None  # never pass a failed read off as zero
    activation_allowed: bool = field(default=False, init=False)


class _Refusal(Exception):
    pass


def _check(condition, reason="ownership"):
    if not condition:
        raise _Refusal(reason)


def _stamp(info):
    return (info.st_dev, info.st_ino, info.st_uid, info.st_mode, info.st_nlink,
            info.st_size, info.st_mtime_ns, info.st_ctime_ns)


class _Tree:
    """Pin each directory. lstat alone wouldn't protect a later open by path."""
    def __init__(self, home, stack):
        _check(home.anchor == "/" and home.parts[1:] and ".." not in home.parts and "$" not in str(home))
        self.home = home
        self.stack = stack
        self.seen = {}
        self.dirs = {}
        fd = self._directory("/", None)
        for part in home.parts[1:]:
            fd = self._directory(part, fd)
        self.dirs[Path()] = fd
        self.owner = os.fstat(fd)
        _check(not self.owner.st_mode & 0o022)

    def _directory(self, name, parent):
        fd = os.open(name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=parent)
        self.stack.callback(os.close, fd)
        return fd

    def directory(self, path):
        if path not in self.dirs:
            info = self.info(path)
            _check(info and stat.S_ISDIR(info.st_mode), "missing-directory")
            fd = self._directory(path.name, self.dirs[path.parent])
            _check(_stamp(info) == _stamp(os.fstat(fd)), "changed")
            self.dirs[path] = fd
        return self.dirs[path]

    def info(self, path):
        parent = self.directory(path.parent)
        try:
            info = os.stat(path.name, dir_fd=parent, follow_symlinks=False)
        except FileNotFoundError:
            info = None
        if info:
            _check(info.st_uid == self.owner.st_uid and info.st_dev == self.owner.st_dev
                   and not info.st_mode & 0o022 and (stat.S_ISDIR(info.st_mode)
                   or (stat.S_ISREG(info.st_mode) and info.st_nlink == 1)), "unsafe-entry")
        stamp = _stamp(info) if info else None
        _check(self.seen.setdefault(path, stamp) == stamp, "changed")
        return info

    @contextmanager
    def open_regular(self, path):
        info = self.info(path)
        _check(info and stat.S_ISREG(info.st_mode), "missing-file")
        fd = os.open(path.name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=self.dirs[path.parent])
        with os.fdopen(fd, "rb") as stream:
            _check(_stamp(info) == _stamp(os.fstat(fd)), "changed")
            yield stream, info
            _check(_stamp(info) == _stamp(os.fstat(fd)), "changed")

    def read(self, path, limit=1024 * 1024):
        with self.open_regular(path) as (stream, info):
            _check(0 < info.st_size <= limit, "file-size")
            data = stream.read(info.st_size + 1)
            _check(len(data) == info.st_size, "changed")
            return data

    def children(self, path):
        return set(os.listdir(self.directory(path))) if self.info(path) else set()

    def recheck(self):
        for path in self.seen:
            self.info(path)
        _check(_stamp(self.owner) == _stamp(os.fstat(self.dirs[Path()])), "changed")


def _unique(pairs):
    result = dict(pairs)
    _check(len(result) == len(pairs), "invalid-record")
    return result


def _record(tree, path):
    value = json.loads(tree.read(path).decode(), object_pairs_hook=_unique)
    _check(isinstance(value, dict), "invalid-record")
    return value


def _key_present(table, field):
    # Only check the presence of the installer field. Never resolve a key file.
    value = table.get(field)
    return isinstance(value, str) and bool(value.strip()) and field + "_file" not in table


def _check_updates(tree):
    # hermes_auto and to_bipagents: an old move may need recovery even
    # without a failed_target. Do not follow any path stored in its plan.
    updates = _CONFIG / "updates.json"
    if tree.info(updates):
        _check(not {"failed_target", "failed_reason"}.intersection(_record(tree, updates)), "hermes-update")
    state = Path(".local/state")
    if not tree.info(state) or not tree.info(state / "bipagents"):
        return
    _check(not tree.info(state / "bipagents/rust-switch.json"), "prior-switch")
    moves = state / "bipagents/hermes-move"
    for entry in tree.children(moves):
        if entry == ".lock":
            lock = tree.info(moves / entry)
            _check(lock and stat.S_ISREG(lock.st_mode), "hermes-update")
            continue
        _check(re.fullmatch(r"[0-9]{8}-[0-9]{6}", entry), "hermes-update")
        journal = _record(tree, moves / entry / "move.json")
        _check(journal.get("step") == "done" and "rollback_failed" not in journal
               and journal.get("record") is None, "hermes-update")


def _managed_config(tree):
    doc = bridgeconf.tomllib.loads(tree.read(_CONFIG / "bridge.toml").decode())
    hermes = doc.get("hermes")
    _check(isinstance(hermes, dict))
    cloud = doc.get("cloud", False)
    coexist = hermes.get("coexist_hermes", False)
    _check(type(cloud) is bool and type(coexist) is bool)
    setup = tree.info(_CONFIG / "setup.json")
    record = _CONFIG / "existing-hermes.json"
    if tree.info(record):
        old = _record(tree, record)
        _check(old.get("preexisting") is True and type(old.get("coexist", False)) is bool
               and not cloud and not setup)
        return None  # includes the older preexisting-only record, before coexist_hermes
    _check(not coexist and (not setup or cloud) and hermes.get("rust_agent", False) is False)
    for name in ("existing-hermes-files", "existing-hermes-patches", "moved.json"):
        _check(not tree.info(_CONFIG / name))
    _check(not tree.info(space.SPACE), "encrypted-layout")
    # A populated pool can contain credentials. Accept only the empty
    # array, never use a spare id to excuse an unlisted profile.
    pool = _CONFIG / "spare-agents.json"
    if tree.info(pool):
        _check(json.loads(tree.read(pool, limit=16)) == [], "spare-pool")
    history = _record(tree, _DATA / "migrations.json")
    done = history.get("done")
    _check(isinstance(done, list) and all(isinstance(step, str) for step in done)
           and _HUB_STEPS.issubset(done) and len(done) == len(set(done)))
    _check("2026-12-10-rust-agent" not in done and "_rust_switch_fallback" not in history, "prior-switch")
    _check_updates(tree)
    # stack.bridge_toml, moving.Inventory and backup._bridge_root_matches.
    # Never expand a user's paths or honor an alternative outbox root.
    home = tree.home
    spaces = doc.get("spaces", {})
    outbox = doc.get("outbox", {})
    _check(isinstance(spaces, dict) and isinstance(outbox, dict) and "container_home" not in hermes)
    _check(_key_present(doc, "bridge_key") and doc.get("host") == "127.0.0.1"
           and type(doc.get("port")) is int and 0 < doc["port"] <= 65535)
    _check(hermes.get("home") == str(home / _HUB) and hermes.get("bin") == str(home / ".local/bin/hermes")
           and doc.get("data_dir") == str(home / _DATA)
           and outbox.get("db_path", str(home / _DATA / "bridge.db")) == str(home / _DATA / "bridge.db")
           and spaces.get("root", str(home / _SPACES)) == str(home / _SPACES)
           and not {"start", "stop", "container_home"}.intersection(spaces))
    return doc


def _layout(tree, doc):
    """Match the configured routes both ways, including the project gateway's own root."""
    agents = doc.get("agents")
    hub = doc["hermes"].get("hub_url")
    _check(isinstance(agents, dict) and agents and isinstance(hub, str))
    local = r"http://127\.0\.0\.1:([1-9][0-9]{0,4})"
    match = re.fullmatch(local, hub)
    _check(match and int(match[1]) + 1 == doc["port"])  # ports.Ports
    ports = {int(match[1]), doc["port"]}
    roots = {_HUB: set()}
    for name, agent in sorted(agents.items()):
        _check(re.fullmatch(r"[a-z0-9][a-z0-9_-]*", name) and name != "default"
               and isinstance(agent, dict) and "host_home" not in agent)
        url = agent.get("hermes_url")
        _check(isinstance(url, str) and _key_present(agent, "hermes_key"))
        root = _HUB
        if "space" in agent:
            root = _SPACES / name
            match = re.fullmatch(local + "/p/" + name, url)
            _check(match and 0 < int(match[1]) <= 65535 and int(match[1]) not in ports
                   and agent["space"] == str(tree.home / root) and "hermes_home" in agent)
            ports.add(int(match[1]))
        else:
            _check(url == hub + "/p/" + name)
        expected = tree.home / root / "profiles" / name
        _check(agent.get("hermes_home", str(expected)) == str(expected))
        uploads = str(expected / "uploads")
        _check(agent.get("upload_dir_host") == uploads and agent.get("upload_dir_container") == uploads)
        roots.setdefault(root, set()).add(name)

    _check(tree.children(_SPACES) == {p.name for p in roots if p != _HUB}, "unknown-space")
    for root, names in roots.items():
        _check(tree.children(root / "profiles") == names, "unknown-profile")
        for folder in [root] + [root / "profiles" / n for n in sorted(names)]:
            config = tree.info(folder / "config.yaml")
            _check(config and stat.S_ISREG(config.st_mode) and config.st_size, "profile-config")
            _check(not tree.info(folder / ".bipagents-unfinished")
                   and not tree.info(folder / ".bipagents-making"), "unfinished")
            tree.info(folder / profile_guard.LOCK_FILE)  # metadata only, never create or acquire it
    return roots


@contextmanager
def _database(tree, path, *, optional=False):
    for suffix in ("-wal", "-shm", "-journal"):
        _check(not tree.info(path.with_name(path.name + suffix)), "journal")
    if optional and not tree.info(path):
        yield None, None
        return
    raw = tree.read(path, _MAX_DB)
    _check(len(raw) >= 100 and raw.startswith(b"SQLite format 3\0")
           and raw[18:20] in (b"\1\1", b"\2\2"), "database-header")
    page_size = int.from_bytes(raw[16:18], "big")
    page_size = 65536 if page_size == 1 else page_size
    _check(512 <= page_size <= 65536 and page_size * int.from_bytes(raw[28:32], "big") == len(raw),
           "database-size")
    evidence = len(raw), hashlib.sha256(raw).hexdigest()
    # deserialize cannot open a WAL image. Only the private in-memory image
    # changes format flags, after excluding *all* journals, including empty ones.
    with closing(sqlite3.connect(":memory:")) as db:
        _check(hasattr(db, "deserialize"), "sqlite-runtime")
        db.deserialize(raw[:18] + b"\1\1" + raw[20:] if raw[18] == 2 else raw)
        del raw
        db.execute("PRAGMA temp_store=MEMORY")
        db.execute("PRAGMA trusted_schema=OFF")
        db.execute("PRAGMA query_only=ON")
        _check(db.execute("PRAGMA integrity_check(1)").fetchone() == ("ok",)
               and db.execute("PRAGMA foreign_key_check").fetchone() is None, "integrity")
        yield db, evidence


# Keys and the columns used by the inventory and subsequent comparisons.
# store.rs before reply_run, including the two columns added at startup.
_BRIDGE = {
    "devices": ("token", "environment agent_ids push_key"),
    "threads": ("id", "agent kind hidden version"),
    "thread_segments": ("agent session_id", "thread_id position linked"),
    "thread_sends": ("agent client_id", "thread_id text attachments message_id"),
    "thread_instant": ("agent client_id", "thread_id text by_model"),
    "long_text_files": ("agent path", "thread_id"),
    "thread_files": ("agent message_id", "thread_id files"),
    "notifications": ("id", "agent type thread_id message_id session_id state push dedupe_key"),
    "watched_runs": ("agent run_id", "session_id"),
    "outbox": ("id", "agent ntfy_id text sent_at session_id attachments"),
    "cron_jobs": ("agent job", "notify"),
    "turn_times": ("agent run_id", "session_id started ended"),
}
# Answers and reactions to one message (1.3.2), all four or none: a home whose bridge is older has none yet. `thread` is
# a conversation's id, no agent beside it.
_BUBBLES = {
    "bubble_sources": ("thread id", "segment row_id meta"),
    "bubble_quotes": ("thread item", "source"),
    "bubble_signs": ("thread id author", "emoji pending"),
    "bubble_links": ("thread id", ""),
}
_STATE = {
    "schema_version": ("", "version"),
    "runtime_epoch": ("singleton", "epoch"),
    "gateway_hygiene_state": ("session_key", "failure_streak"),
    "conversation_generations": ("source session_key", "generation"),
    "gateway_heartbeats": ("backend_id", "pid"),
    "compression_locks": ("session_id", "holder"),
    "session_turn_leases": ("conversation_id", "holder"),
    "sessions": ("id", "source parent_session_id started_at hidden archived profile_name"),
    "messages": ("id", "session_id role content timestamp message_uid display_order"),
    "system_prompts": ("hash", "prompt"),
    "session_model_usage": ("session_id model billing_provider billing_base_url billing_mode task", "input_tokens"),
    "state_meta": ("key", "value"),
    "gateway_routing": ("scope session_key", "entry_json"),
    "session_admissions": ("seq", "target_session_id status"),
    "worker_executions": ("execution_id", "session_id status"),
    "worker_receipts": ("execution_id sequence", "payload_digest"),
    "async_delegations": ("delegation_id", "state delivery_state"),
}
_SUBAGENTS = "resumable_subagents"


def _counts(db, layout):
    tables = {name for schema, name, kind, *_ in db.execute("PRAGMA table_list")
              if schema == "main" and kind == "table" and not name.startswith("sqlite_")}
    _check(tables == layout.keys(), "tables")
    counts = []
    for table, (key, required) in layout.items():  # only static identifiers
        columns = db.execute(f'PRAGMA table_info("{table}")').fetchall()
        primary = sorted((col[5], col[1]) for col in columns if col[5])
        _check([name for _, name in primary] == key.split()
               and set(required.split()) <= {col[1] for col in columns}, "columns")
        counts.append((table, db.execute(f'SELECT count(*) FROM "{table}"').fetchone()[0]))
    return tuple(counts)


def _bridge(db, agents):
    _check(db.execute("PRAGMA user_version").fetchone() == (0,), "bridge-version")
    bubbles = db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='bubble_sources'").fetchone()
    counts = _counts(db, {**_BRIDGE, **(_BUBBLES if bubbles else {})})
    for table in _BRIDGE:
        if table == "devices":
            continue
        _check(all(a in agents for a, in db.execute(f'SELECT DISTINCT agent FROM "{table}"')), "unknown-agent")
        if "thread_id" in _BRIDGE[table][1].split():
            _check(not db.execute(f"""SELECT 1 FROM "{table}" x
                LEFT JOIN threads t ON t.id=x.thread_id AND t.agent=x.agent
                WHERE x.thread_id IS NOT NULL AND t.id IS NULL LIMIT 1""").fetchone(), "thread-reference")
    _check(not db.execute("SELECT 1 FROM watched_runs LIMIT 1").fetchone()
           and not db.execute("SELECT 1 FROM thread_sends WHERE message_id IS NULL LIMIT 1").fetchone(), "pending")
    return counts


def _state(db, bridge, agent):
    _check(db.execute("SELECT type FROM sqlite_master WHERE name='schema_version'").fetchall()
           == [("table",)], "hermes-version")
    versions = db.execute("SELECT version FROM schema_version LIMIT 2").fetchall()
    _check(len(versions) == 1 and type(versions[0][0]) is int and versions[0][0] in (33, 34), "hermes-version")
    version = versions[0][0]
    _check(db.execute("PRAGMA user_version").fetchone()[0] in (0, version), "hermes-version")
    layout = dict(_STATE)
    if version == 34:
        layout["sessions"] = ("id", layout["sessions"][1] + " prompt_cache_clock")
        layout[_SUBAGENTS] = ("subagent_id", "state pinned record_json created_at updated_at")
    counts = _counts(db, layout)
    if version == 33:
        _check("prompt_cache_clock" not in {r[1] for r in db.execute("PRAGMA table_info(sessions)")},
               "hermes-version")
    _check(not db.execute("""SELECT 1 FROM messages m LEFT JOIN sessions s ON m.session_id=s.id
                           WHERE s.id IS NULL OR typeof(message_uid)!='text' OR trim(message_uid)='' LIMIT 1""").fetchone()
           and not db.execute("SELECT 1 FROM messages GROUP BY message_uid HAVING count(*)>1 LIMIT 1").fetchone()
           and not db.execute("SELECT 1 FROM sessions WHERE typeof(id)!='text' OR trim(id)='' LIMIT 1").fetchone(),
           "identity")
    for table in ("worker_executions", "session_admissions"):
        _check(not db.execute(f"SELECT 1 FROM {table} WHERE status IS NOT 'terminal' LIMIT 1").fetchone(), "pending")
    totals = dict(counts)
    _check(not any(totals.get(t) for t in (_SUBAGENTS, "async_delegations", "session_turn_leases",
                                           "compression_locks")), "pending")
    if agent is None:
        _check(not totals["sessions"], "unassigned-session")
    else:
        _check(not db.execute("""SELECT 1 FROM sessions WHERE profile_name IS NOT NULL
                                 AND profile_name NOT IN ('', ?) LIMIT 1""", (agent,)).fetchone(), "session-owner")
        for sid, in bridge.execute("SELECT session_id FROM thread_segments WHERE agent=?", (agent,)):
            _check(db.execute("SELECT 1 FROM sessions WHERE id=?", (sid,)).fetchone(), "session-reference")
    return version, counts


def _stores(roots):
    for root, names in roots.items():
        kind = "hub" if root == _HUB else "project"
        # A gateway may never have opened a store. A named profile must have one.
        yield root / "state.db", kind + "_gateway", None
        for agent in sorted(names):
            yield root / "profiles" / agent / "state.db", kind, agent


def _observe(tree, doc, roots):
    sources = []
    with _database(tree, _DATA / "bridge.db") as (bridge, evidence):
        sources.append(Source("bridge", *evidence, None, _bridge(bridge, doc["agents"])))
        for path, role, agent in _stores(roots):
            with _database(tree, path, optional=agent is None) as (db, evidence):
                if db is not None:
                    sources.append(Source(role, *evidence, *_state(db, bridge, agent)))
    return tuple(sources)


def inventory(home: Path) -> Inventory:
    """Observe one explicit offline home. No paths, identifiers or raw exceptions in diagnostics."""
    try:
        with ExitStack() as stack:
            tree = _Tree(home, stack)
            doc = _managed_config(tree)
            if doc is None:
                tree.recheck()
                return Inventory("personal", "personal-hermes")
            roots = _layout(tree, doc)
            sources = _observe(tree, doc, roots)
            tree.recheck()
            return Inventory("managed", None, sources)
    except _Refusal as exc:
        return Inventory("uncertain", exc.args[0])
    except sqlite3.Error:
        return Inventory("uncertain", "database")
    except (OSError, ValueError, OverflowError, RecursionError, MemoryError):
        return Inventory("uncertain", "unreadable")
