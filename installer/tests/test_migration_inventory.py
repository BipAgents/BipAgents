"""Offline only. Real SQL text, fabricated homes and no installer/service commands."""
import hashlib
import json
import os
import sqlite3
import tempfile
import unittest
from contextlib import closing
from pathlib import Path
from unittest.mock import patch

from bipinstall import migration_inventory as mi


BRIDGE = Path(__file__).resolve().parents[2] / "bridge-rs"
# 395b71a12 and 21e09522f have the same store DDL, before reply_run.
STORE = (BRIDGE / "src/store.rs").read_text().split('pub const SCHEMA: &str = "', 1)[1].split('";', 1)[0]
STORE = STORE.replace("    reply_run TEXT,\n", "") + """
ALTER TABLE devices ADD COLUMN push_key TEXT;
ALTER TABLE outbox ADD COLUMN attachments TEXT;
"""
# Use the two upstream golden tables, plus the bridge's pinned auxiliary DDL.
DDL = (BRIDGE / "src/agent_runtime/state_db.rs").read_text().split('const SCHEMA_SQL: &str = r#"', 1)[1].split('"#;', 1)[0]
STATE = (DDL[:DDL.index("CREATE TABLE IF NOT EXISTS sessions")]
         + (BRIDGE / "tests/golden/hermes_state_schema.sql").read_text()
         + DDL[DDL.index("CREATE TABLE IF NOT EXISTS session_model_usage"):])


def sql(path, statements):
    with closing(sqlite3.connect(path)) as db:
        db.executescript(statements)


def state(path, version, name=None):
    text = STATE
    if version == 33:
        text = text.replace("    prompt_cache_clock TEXT,\n", "").replace("SELECT 34 WHERE", "SELECT 33 WHERE")
        text = (text[:text.index("CREATE TABLE IF NOT EXISTS resumable_subagents")]
                + text[text.index("CREATE VIEW IF NOT EXISTS messages_fts_src"):])
    sql(path, "PRAGMA journal_mode=WAL;" + text)
    if name:
        sql(path, f"""
            INSERT INTO sessions(id,source,started_at) VALUES('session-{name}','api_server',1);
            INSERT INTO messages(session_id,role,content,timestamp,message_uid)
            VALUES('session-{name}','user','private-body',1,'private-uid-{name}');
        """)


def fingerprint(root):
    """Include directory entries, link text, inode, mode and timestamps except atime."""
    result = {}
    for p in [root, *root.rglob("*")]:
        st = p.lstat()
        content = None
        if p.is_symlink():
            content = os.readlink(p)
        elif p.is_file():
            content = hashlib.sha256(p.read_bytes()).hexdigest()
        result[str(p.relative_to(root))] = (st.st_ino, st.st_mode, st.st_mtime_ns, st.st_ctime_ns, content)
    return result


class InventoryTests(unittest.TestCase):
    def setUp(self):
        # The battery's fuse2fs checkout lacks exclusive directory rename and
        # can change SQLite sidecar timestamps on read. Keep each complete
        # rehearsal on a single native filesystem, including its destination.
        tmp = tempfile.TemporaryDirectory(dir=os.environ.get("BATTERY_NATIVE_TMPDIR"))
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.home = home = self.root / "private-home"
        self.cfg = home / ".config/bipagents/bridge.toml"
        self.record = self.cfg.with_name("existing-hermes.json")
        self.data = home / ".local/share/bipagents"
        self.bridge = self.data / "bridge.db"
        self.history = self.data / "migrations.json"
        self.hub = home / ".hermes"
        self.project = self.data / "spaces/private-project"
        self.profile = self.hub / "profiles/private-agent"
        self.named = self.profile / "state.db"
        self.other = self.project / "profiles/private-project/state.db"
        for folder in (self.profile, self.other.parent, self.cfg.parent):
            folder.mkdir(parents=True)
        for folder in (self.hub, self.project, self.profile, self.other.parent):
            (folder / "config.yaml").write_text("private-settings")
        # stack.bridge_toml followed by the space move in spaces.rs.
        self.cfg.write_text(f'''# Written by the BipAgents installer. Keys here: chmod 600.
bridge_key = "private-placeholder"
host = "127.0.0.1"
port = 8643
data_dir = "{self.data}"
[hermes]
bin = "{home}/.local/bin/hermes"
home = "{self.hub}"
hub_url = "http://127.0.0.1:8642"
[agents.private-agent]
hermes_url = "http://127.0.0.1:8642/p/private-agent"
hermes_key = "private-placeholder"
upload_dir_host = "{self.profile}/uploads"
upload_dir_container = "{self.profile}/uploads"
[agents.private-project]
hermes_url = "http://127.0.0.1:8660/p/private-project"
hermes_key = "private-placeholder"
isolated = true
space = "{self.project}"
hermes_home = "{self.other.parent}"
upload_dir_host = "{self.other.parent}/uploads"
upload_dir_container = "{self.other.parent}/uploads"
''')
        self.history.write_text(json.dumps({"done": ["2026-11-13-hub-key", "2026-11-24-hub-runs-16",
                                                     "2026-12-10-hermes-installs-off", "2026-12-09-bridge-door"]}))
        sql(self.bridge, "PRAGMA journal_mode=WAL;" + STORE)
        for name, db, version in (("private-agent", self.named, 33), ("private-project", self.other, 34)):
            state(db, version, name)
            sql(self.bridge, f"""
                INSERT INTO threads(id,agent,kind,created_at,updated_at) VALUES('t-{name}','{name}','main','1','1');
                INSERT INTO thread_segments VALUES('{name}','session-{name}','t-{name}',0,'main','1');
            """)

    def observe(self, origin="uncertain", home=None):
        before = fingerprint(self.root)
        connect = sqlite3.connect

        def memory_only(target, *args, **kwargs):
            self.assertEqual(target, ":memory:")
            return connect(target, *args, **kwargs)

        with patch.object(sqlite3, "connect", memory_only), patch.object(Path, "home", side_effect=AssertionError):
            result = mi.inventory(home or self.home)
        self.assertEqual(before, fingerprint(self.root))
        self.assertNotIn("private-", repr(result))
        self.assertFalse(result.activation_allowed)
        self.assertEqual(origin, result.origin, result)
        if origin != "managed":
            self.assertIsNone(result.sources)
            self.assertTrue(result.issue)
        return result

    def test_hub_and_project_wal_closed(self):
        state(self.hub / "state.db", 33)
        state(self.project / "state.db", 34)
        result = self.observe("managed")
        self.assertEqual(result, self.observe("managed"))
        self.assertEqual([(s.kind, s.schema) for s in result.sources], [
            ("bridge", None), ("hub_gateway", 33), ("hub", 33), ("project_gateway", 34), ("project", 34)])
        for src, path in zip(result.sources, (self.bridge, self.hub / "state.db", self.named,
                                               self.project / "state.db", self.other)):
            self.assertEqual(src.sha256, hashlib.sha256(path.read_bytes()).hexdigest())
            self.assertEqual(src.size, path.stat().st_size)
        self.assertEqual(dict(result.sources[0].counts)["threads"], 2)
        self.assertEqual(dict(result.sources[-1].counts)["messages"], 1)

    def test_offer_and_no_gateway_store(self):
        self.cfg.write_text('cloud = true\n' + self.cfg.read_text() +
                            f'\n[spaces]\nroot="{self.data}/spaces"\n[outbox]\ndb_path="{self.bridge}"\n')
        sql(self.named, "PRAGMA user_version=33")
        sql(self.other, "PRAGMA user_version=34")
        self.assertEqual([s.kind for s in self.observe("managed").sources], ["bridge", "hub", "project"])

    def test_personal_no_profile_or_database_read(self):
        for record in ({"preexisting": True}, {"preexisting": True, "coexist": True}):
            self.record.write_text(json.dumps(record))
            with patch.object(mi, "_layout", side_effect=AssertionError), patch.object(sqlite3, "connect",
                                                                                        side_effect=AssertionError):
                self.assertEqual(mi.inventory(self.home).origin, "personal")
            self.observe("personal")
        self.cfg.write_text("cloud=true\n" + self.cfg.read_text())
        self.observe()

    def test_invalid_or_contradictory_evidence(self):
        for bad in ("", "[]", "{}", "null", '{"preexisting":"true"}', '{"preexisting":false}',
                    '{"preexisting":true,"preexisting":false}', '{"coexist":true}', '{"private-":'):
            with self.subTest(bad=bad):
                self.record.write_text(bad)
                self.observe()
        self.record.unlink()
        self.history.write_text('{"done":["2026-12-09-bridge-door"]}')
        self.observe()
        self.history.unlink()
        self.observe()

    def test_unfinished_and_stale_switches(self):
        for marker in (self.hub / ".bipagents-unfinished", self.profile / ".bipagents-making",
                       self.home / ".local/state/bipagents/rust-switch.json",
                       self.cfg.with_name("existing-hermes-files"), self.data / "space",
                       self.cfg.with_name("updates.json")):
            with self.subTest(marker=marker.name):
                marker.parent.mkdir(exist_ok=True, parents=True)
                marker.write_text('{"failed_target":"private-build"}')
                self.observe()
                marker.unlink()

    def test_config_ambiguity(self):
        good = self.cfg.read_text()
        for change in ('[spaces]\nstart="private-cmd"', '[spaces]\nstop="private-cmd"',
                       '[spaces]\nroot="~/other"', '[outbox]\ndb_path="/private-elsewhere"',
                       '[outbox]\ndb_path="nested/bridge.db"', 'host_home="/private-home"',
                       '[agents.default]\nhermes_url="http://127.0.0.1:8642"', 'invalid="private-'):
            self.cfg.write_text(good + change)
            self.observe()
        for change in ("coexist_hermes=true", 'coexist_hermes="false"', "rust_agent=true"):
            self.cfg.write_text(good.replace("[hermes]", "[hermes]\n" + change))
            self.observe()
        for old, new in (("8660", "8642"), ("/p/private-agent", "/p/other"),
                         (str(self.other.parent), str(self.profile)), ("[agents.private-agent]", '[agents."../bad"]'),
                         (str(self.data), str(self.root / "outside")), ("[hermes]", "[other]")):
            self.cfg.write_text(good.replace(old, new))
            self.observe()

    def test_extra_profiles_spaces_and_missing_sources(self):
        for parent in (self.hub / "profiles", self.project / "profiles", self.project.parent):
            extra = parent / "default"
            extra.mkdir()
            self.observe()
            extra.rmdir()
        for path in (self.hub / "config.yaml", self.other.parent / "config.yaml", self.named,
                     self.other, self.bridge, self.cfg):
            saved = self.root / "moved"
            path.rename(saved)
            self.observe()
            saved.rename(path)
        self.observe(home=self.root / "absent")

    def test_no_follow_even_for_parent_or_record(self):
        for path in (self.home, self.home / ".local", self.cfg.parent, self.cfg, self.hub,
                     self.project.parent, self.profile, self.other, self.bridge, self.history):
            with self.subTest(component=path.name):
                external = self.root / "outside"
                path.rename(external)
                path.symlink_to(external)
                self.observe()
                path.unlink()
                external.rename(path)
        self.record.symlink_to(self.root / "missing")
        self.observe()

    def test_multiple_links_special_files_and_writable_sources(self):
        extra = self.root / "outside"
        os.link(self.named, extra)
        self.observe()
        extra.unlink()
        self.named.chmod(0o666)
        self.observe()
        self.named.unlink()
        os.mkfifo(self.named)
        self.observe()

    def test_journals_even_without_main_file(self):
        for path in (self.named, self.bridge, self.other, self.hub / "state.db"):
            for suffix in ("-wal", "-shm", "-journal"):
                journal = path.with_name(path.name + suffix)
                journal.touch()
                self.assertEqual(self.observe().issue, "journal")
                journal.write_bytes(b"private-hot")
                self.observe()
                journal.unlink()

    def test_live_synthetic_wal_excluded(self):
        with closing(sqlite3.connect(self.other)) as writer:
            writer.execute("UPDATE sessions SET hidden=1")
            writer.commit()
            self.assertTrue(self.other.with_name("state.db-wal").stat().st_size)
            self.assertEqual(self.observe().issue, "journal")

    def test_a_bridge_from_before_the_reactions_has_none_of_their_tables(self):
        whole = self.bridge.read_bytes()
        gone = [f"DROP TABLE bubble_{name}" for name in ("quotes", "signs", "links", "sources")]
        sql(self.bridge, ";".join(gone))
        self.observe("managed")
        self.bridge.write_bytes(whole)
        sql(self.bridge, gone[0])   # some of them only: not a bridge of ours
        self.observe()

    def test_wrong_schema_and_inconsistent_rows(self):
        for path, statements in [
            (self.named, ("DELETE FROM schema_version", "INSERT INTO schema_version VALUES(33)",
                          "UPDATE schema_version SET version=35", "PRAGMA user_version=34",
                          "UPDATE schema_version SET version=34", "UPDATE messages SET message_uid=NULL",
                          "UPDATE messages SET session_id='orphan'", "DROP TABLE messages",
                          "INSERT INTO messages(session_id,role,timestamp,message_uid) SELECT session_id,role,2,message_uid FROM messages",
                          "CREATE TABLE private_unknown(id)", "ALTER TABLE messages RENAME COLUMN message_uid TO wrong")),
            (self.other, ("DROP TABLE resumable_subagents", "UPDATE schema_version SET version=33",
                          "INSERT INTO worker_executions VALUES('x','session-private-project','cron',1,1,'running','digest',0)")),
            (self.bridge, ("PRAGMA user_version=99", "DROP TABLE devices", "DROP TABLE threads",
                           "UPDATE threads SET agent='private-unknown' WHERE agent='private-agent'", "UPDATE thread_segments SET session_id='missing'",
                           "UPDATE thread_segments SET thread_id='t-private-agent'",
                           "INSERT INTO watched_runs VALUES('private-agent','r',NULL,'1')")),
        ]:
            before = path.read_bytes()
            for statement in statements:
                with self.subTest(sql=statement):
                    sql(path, statement)
                    self.observe()
                    path.write_bytes(before)

    def test_corruption_and_empty_files(self):
        for path in (self.bridge, self.named):
            original = path.read_bytes()
            for damaged in (b"", b"private-broken", original[:256], original[:100] + bytes(len(original)-100)):
                path.write_bytes(damaged)
                self.observe()
            path.write_bytes(original)

    def test_change_during_scan_is_not_a_valid_inventory(self):
        original = mi._observe

        def race(*args):
            result = original(*args)
            self.named.with_name("state.db-wal").touch()
            return result

        with patch.object(mi, "_observe", race):
            result = mi.inventory(self.home)
        self.assertEqual((result.origin, result.sources, result.issue), ("uncertain", None, "changed"))

    def test_interrupted_hermes_moves(self):
        moves = self.home / ".local/state/bipagents/hermes-move"
        journal = moves / "20261212-120000/move.json"
        journal.parent.mkdir(parents=True)
        (moves / ".lock").touch()
        self.observe()
        for value in ({"step": "moving"}, {"step": "rolled-back"}, {"step": "done", "rollback_failed": ["x"]},
                      {"step": "done", "record": "private-file"}):
            journal.write_text(json.dumps(value))
            self.observe()
        journal.write_text('{"step":"done","record":null}')
        self.observe("managed")
        journal.unlink()
        journal.symlink_to(self.history)
        self.observe()

    def test_spare_pool_and_fallback_require_review(self):
        pool = self.cfg.with_name("spare-agents.json")
        pool.write_text("[]")
        self.observe("managed")
        pool.write_text('[{"id": "private-agent"}]')
        self.observe()
        pool.unlink()
        history = json.loads(self.history.read_text())
        history["_rust_switch_fallback"] = {}
        self.history.write_text(json.dumps(history))
        self.assertEqual(self.observe().issue, "prior-switch")

    def test_unassigned_gateway_conversation_or_foreign_session(self):
        gateway = self.hub / "state.db"
        state(gateway, 33, "unassigned")
        self.assertEqual(self.observe().issue, "unassigned-session")
        gateway.unlink()
        sql(self.other, "UPDATE sessions SET profile_name='private-agent'")
        self.assertEqual(self.observe().issue, "session-owner")

    def test_missing_profile_or_no_agents_even_when_stores_are_empty(self):
        # A registered profile must exist. Never infer an empty store from a missing file.
        sql(self.bridge, "DELETE FROM thread_segments; DELETE FROM threads")
        for db in (self.named, self.other):
            sql(db, "DELETE FROM messages; DELETE FROM sessions")
        result = self.observe("managed")
        self.assertEqual(dict(result.sources[-1].counts)["messages"], 0)
        self.named.unlink()
        self.observe()
        self.cfg.write_text(self.cfg.read_text().split("[agents.")[0])
        self.assertEqual(self.observe().issue, "ownership")

    def test_no_writes_or_ambient_lookup_for_readonly_install(self):
        for db in (self.bridge, self.named, self.other):
            db.chmod(0o400)
        for marker in (self.profile / ".env", self.hub / "shared", self.home / ".local/bin"):
            marker.symlink_to(self.root / "private-unmanaged")
        calls = []
        open_file = os.open

        def read_only(name, flags, *args, **kwargs):
            calls.append(name)
            self.assertFalse(flags & (os.O_WRONLY | os.O_RDWR | os.O_CREAT | os.O_TRUNC))
            self.assertTrue(flags & os.O_NOFOLLOW)
            return open_file(name, flags, *args, **kwargs)

        with patch.object(os, "open", read_only):
            result = mi.inventory(self.home)
        self.assertEqual(result.origin, "managed")
        self.assertTrue({"state.db", "bridge.db"} <= set(calls))
        self.assertFalse({".env", "shared", "bin", "config.yaml", "keys.json"} & set(calls))
        self.observe("managed")

    def test_failure_messages_are_not_exposed(self):
        with patch.object(mi._Tree, "read", side_effect=PermissionError("private-path")), \
                patch("builtins.print", side_effect=AssertionError):
            self.assertEqual(self.observe().issue, "unreadable")
        with patch.object(mi, "_bridge", side_effect=sqlite3.DatabaseError("private-query")):
            self.assertEqual(self.observe().issue, "database")
