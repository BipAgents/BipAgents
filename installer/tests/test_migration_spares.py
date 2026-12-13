"""Only fabricated homes, synthetic credentials and the offline SQL fixtures."""
import json
import os
import sqlite3
import unittest
from pathlib import Path
from unittest.mock import patch

import test_migration_inventory as fixtures
from bipinstall import migration_inventory as inv
from bipinstall import migration_snapshot as snapshot
from bipinstall import migration_spares as spares

ONE = "agent_0123abcd"
TWO = "agent_89abcdef"


class SpareTests(unittest.TestCase):
    def setUp(self):
        fixtures.InventoryTests.setUp(self)
        self.cfg.write_text("cloud = true\n" + self.cfg.read_text())
        self.pool = self.cfg.with_name("spare-agents.json")
        self.folder = self.profile.parent / ONE
        self.store = self.folder / "state.db"

    def row(self, name=ONE):
        uploads = str(self.profile.parent / name / "uploads")
        return dict(id=name, key=("A" if name == ONE else "B") * 42 + "A",
                    upload_dir_host=uploads, upload_dir_container=uploads, sandboxed=False)

    def write(self, *rows):
        self.pool.write_text(json.dumps(rows, separators=(",", ":")))
        self.pool.chmod(0o600)

    def candidate(self, name=ONE):
        folder = self.profile.parent / name
        folder.mkdir()
        for f in ("config.yaml", ".env", "SOUL.md", "bipagents-settings.json"):
            (folder / f).write_text("private-opaque")
        (folder / ".env").chmod(0o600)
        (folder / inv.profile_guard.LOCK_FILE).touch()
        (folder / "uploads").mkdir()
        return self.row(name)

    def observe(self, issue="unproven-provenance", status="uncertain"):
        before = fixtures.fingerprint(self.root)
        with patch.object(Path, "home", side_effect=AssertionError):
            result = spares.classify_spares(self.home)
        self.assertEqual(before, fixtures.fingerprint(self.root))
        self.assertEqual(result, spares.PoolReport(status, issue))
        self.assertFalse(result.activation_allowed)
        for value in (ONE, TWO, self.row()["key"], "private-", str(self.home)):
            self.assertNotIn(value, repr(result))

    def test_absence_and_empty_require_the_original_inventory(self):
        self.observe(None, "absent")
        self.write()
        self.observe(None, "empty")
        self.other.unlink()
        self.observe("missing-file")

    def test_matching_local_evidence_never_licenses_exclusion(self):
        self.write(self.candidate(), self.candidate(TWO))
        fixtures.state(self.store, 33)
        fixtures.state(self.profile.parent / TWO / "state.db", 34)
        self.observe()
        self.assertIsNone(inv.inventory(self.home).sources)
        with self.assertRaises(snapshot.SnapshotError):
            with snapshot.snapshot_databases(self.home, self.root, include_profile_files=True):
                self.fail("unexpected snapshot")

    def test_only_memory_sqlite_and_read_only_no_follow_no_payloads(self):
        self.write(self.candidate())
        fixtures.state(self.store, 34)
        connect, open_file = sqlite3.connect, os.open
        seen = set()

        def readonly(name, flags, *args, **kwargs):
            self.assertFalse(flags & (os.O_WRONLY | os.O_RDWR | os.O_CREAT | os.O_TRUNC))
            self.assertTrue(flags & os.O_NOFOLLOW)
            if not flags & os.O_DIRECTORY:
                seen.add(name)
            return open_file(name, flags, *args, **kwargs)

        def memory(target, *args, **kwargs):
            self.assertEqual(target, ":memory:")
            return connect(target, *args, **kwargs)

        with patch.object(sqlite3, "connect", memory), patch.object(os, "open", readonly):
            self.observe()
        self.assertEqual(seen, {"bridge.toml", "migrations.json", "spare-agents.json", "bridge.db", "state.db"})

    def test_personal_or_ambiguous_never_reads_pool_or_profiles(self):
        self.write(self.candidate())
        with patch.object(spares, "_pool", side_effect=AssertionError), \
                patch.object(sqlite3, "connect", side_effect=AssertionError):
            self.record.write_text('{"preexisting":true}')
            self.observe("ownership")
            self.record.unlink()
            self.cfg.write_text(self.cfg.read_text().replace("[hermes]", "[hermes]\ncoexist_hermes=true"))
            self.observe("ownership")

    def test_interrupted_take_before_listing_even_with_empty_or_missing_pool(self):
        row = self.candidate()
        self.observe("unlisted-profile")
        self.write()
        self.observe("unlisted-profile")
        (self.folder / "SOUL.md").write_text("private-new-personality")
        (self.folder / "profile.yaml").write_text("description: private-role")
        self.write(self.candidate(TWO))
        self.observe("unlisted-profile")
        # A stale copy of the previous JSON restores exactly the same id
        # and key. The opaque files may already belong to a real person.
        self.write(row, self.row(TWO))
        self.observe()

    def test_replayed_row_after_take_is_indistinguishable_before_first_profile_edit(self):
        row = self.candidate()
        self.write(row)
        before = spares.classify_spares(self.home)
        # take() committed its removal. A prior pool copy reappears
        # before from_spare() changes anything in the profile.
        self.write()
        self.observe("unlisted-profile")
        self.write(row)
        self.assertEqual(spares.classify_spares(self.home), before)
        self.assertEqual(before, spares.PoolReport("uncertain", "unproven-provenance"))

    def test_taken_name_is_a_real_agent_and_stale_row_conflicts(self):
        row = self.candidate()
        self.cfg.write_text(self.cfg.read_text() + f"""
[agents.{ONE}]
display_name = "private-name"
hermes_url = "http://127.0.0.1:8642/p/{ONE}"
hermes_key = "{row['key']}"
upload_dir_host = "{self.folder}/uploads"
upload_dir_container = "{self.folder}/uploads"
""")
        fixtures.state(self.store, 33, ONE)
        self.observe(None, "absent")
        self.write(self.candidate(TWO))
        self.observe()
        self.write(row, self.row(TWO))
        self.observe("declared-agent")

    def test_declared_project_homonym_with_valid_project_paths(self):
        self.write(self.candidate())
        self.project.rename(self.project.parent / ONE)
        (self.project.parent / ONE / "profiles/private-project").rename(self.project.parent / ONE / "profiles" / ONE)
        self.cfg.write_text(self.cfg.read_text().replace("private-project", ONE))
        self.observe("declared-agent")

    def test_homonyms_and_unexpected_routing(self):
        self.write(self.candidate())
        other = self.project / "profiles" / ONE
        other.mkdir()
        self.observe("unlisted-profile")
        other.rmdir()
        good = self.cfg.read_text()
        self.cfg.write_text(good.replace(str(self.profile), str(self.folder)))
        self.observe("identity")
        self.cfg.write_text(good.replace("private-agent", ONE.upper()))
        self.observe("identity")

    def test_torn_or_pending_writes_and_markers(self):
        self.write(self.candidate())
        for marker in (self.pool.with_suffix(".tmp"), self.cfg.with_name(".bridge.toml.12.3.tmp"),
                       self.cfg.with_name("agents-preparing.json"), self.cfg.with_name("claim-pending.json"),
                       self.cfg.with_name(".agents-preparing.json.bipagents-tmp"),
                       self.folder / ".bipagents-making", self.folder / ".bipagents-unfinished",
                       self.profile / ".bipagents-making"):
            with self.subTest(name=marker.name):
                marker.write_text("private-pending")
                self.observe("unfinished")
                marker.unlink()

    def test_stale_entries_and_profile_without_config(self):
        self.write(self.candidate(), self.row(TWO))
        self.observe("stale-pool")
        self.write(self.row())
        (self.folder / "config.yaml").unlink()
        self.observe("profile-config")

    def test_invalid_json_and_schema_never_become_empty(self):
        row = self.candidate()
        self.write(row)
        for payload, issue in ((b'{"id":1,"id":2}', "invalid-record"), (b"[", "unreadable"),
                               (b"\xff", "unreadable"), (b"[] trailing", "unreadable"),
                               (b"{}", "pool-format"), (b"[null]", "pool-format"),
                               (b" " * 65537, "file-size")):
            with self.subTest(issue=issue):
                self.pool.write_bytes(payload)
                self.observe(issue)
        for change, issue in (({"extra": True}, "pool-format"), ({"sandboxed": 0}, "pool-format"),
                              ({"id": []}, "pool-id"), ({"id": ONE.upper()}, "pool-id"),
                              ({"id": "agent_0000000g"}, "pool-id"), ({"id": "../bad"}, "pool-id"),
                              ({"key": "private-key"}, "pool-key"), ({"key": "A" * 42 + "B"}, "pool-key"),
                              ({"upload_dir_host": str(self.profile)}, "pool-route"),
                              ({"upload_dir_container": []}, "pool-route")):
            self.write(row | change)
            self.observe(issue)
        for key in row:
            self.write({k: v for k, v in row.items() if k != key})
            self.observe("pool-format")

    def test_duplicate_identity_or_credential(self):
        row, other = self.candidate(), self.candidate(TWO)
        self.write(row, row)
        self.observe("pool-id")
        self.write(row, other | {"key": row["key"]})
        self.observe("pool-key")
        self.cfg.write_text(self.cfg.read_text().replace("private-placeholder", row["key"]))
        self.write(row, other)
        self.observe("pool-key")

    def test_external_resources_and_pool_policy(self):
        row = self.candidate()
        self.write(row | {"sandboxed": True, "upload_dir_container": "/fichiers"})
        self.observe("external-resources")
        vnc = row | {"desktop_vnc": "tcp://127.0.0.1:5902",
                     "desktop_vnc_password_file": str(self.data / "browsers" / ONE / "vnc.pass")}
        self.write(vnc)
        self.observe("external-resources")
        self.write(vnc | {"desktop_vnc_password_file": "/private-elsewhere"})
        self.observe("pool-route")
        self.write(row)
        self.cfg.write_text(self.cfg.read_text().replace("cloud = true", "cloud = false"))
        self.observe("pool-policy")
        self.cfg.write_text(self.cfg.read_text() + "\n[place]\nspare_agents = 1\n")
        self.observe()

    def test_device_subscriptions_include_json_references(self):
        self.write(self.candidate())
        for value in (json.dumps([ONE]), json.dumps(["private-agent", ONE.upper()]), '[{}]', '{}', 'false',
                      '["private-agent","private-agent"]', '["private-agent"]', 'bad'):
            fixtures.sql(self.bridge, f"""DELETE FROM devices;
                INSERT INTO devices VALUES ('private-token','dev','{value}','1','1',NULL);""")
            self.observe("unreadable" if value == "bad" else
                         "unproven-provenance" if value == '["private-agent"]' else "device-reference")

    def test_bridge_agent_references_including_non_thread_data(self):
        self.write(self.candidate())
        for table, columns, values in (("threads", "id,kind,created_at,updated_at", "'x','main','1','1'"),
                                      ("outbox", "id,text,created_at", "'x','private-body','1'"),
                                      ("cron_jobs", "job", "'private-job'"),
                                      ("notifications", "id,type,state,created_at", "'x','a','b','1'")):
            with self.subTest(table=table):
                fixtures.sql(self.bridge, f"INSERT INTO {table}(agent,{columns}) VALUES('{ONE}',{values})")
                self.observe("unknown-agent")
                fixtures.sql(self.bridge, f"DELETE FROM {table} WHERE agent='{ONE}'")

    def test_foreign_profile_ownership_and_gateway_references(self):
        self.write(self.candidate())
        fixtures.sql(self.other, f"UPDATE sessions SET profile_name='{ONE}'")
        self.observe("session-owner")
        fixtures.sql(self.other, f"UPDATE sessions SET profile_name=NULL, transport_profile='{ONE}'")
        self.observe("profile-reference")
        fixtures.sql(self.other, "UPDATE sessions SET transport_profile=NULL")
        gateway = self.hub / "state.db"
        fixtures.state(gateway, 33)
        fixtures.sql(gateway, f"INSERT INTO gateway_heartbeats VALUES('x',1,1,1,'{ONE}','')")
        self.observe("profile-reference")

    def test_opaque_gateway_routes_cannot_prove_absence_of_references(self):
        self.write(self.candidate())
        fixtures.sql(self.named, f"INSERT INTO gateway_routing VALUES('scope','x','{ONE}',1)")
        self.observe("profile-reference")

    def test_even_an_empty_session_or_non_chat_state_is_data(self):
        self.write(self.candidate())
        fixtures.state(self.store, 34)
        fixtures.sql(self.store, "INSERT INTO sessions(id,source,started_at) VALUES('private-id','api_server',1)")
        self.observe("unassigned-session")
        fixtures.sql(self.store, "DELETE FROM sessions; INSERT INTO state_meta VALUES('x','private-data')")
        self.observe("profile-data")

    def test_hidden_history_and_payloads_even_zero_length(self):
        self.write(self.candidate())
        for name in ("uploads/empty", "knowledge/page", "memories/USER.md", "private-unknown", ".private"):
            path = self.folder / name
            path.parent.mkdir(exist_ok=True)
            path.touch()
            self.observe("profile-data")
            path.unlink()
        fixtures.state(self.store, 33, ONE)
        fixtures.sql(self.store, "UPDATE sessions SET hidden=1, archived=1")
        self.observe("unassigned-session")

    def test_journals_even_without_main_and_corrupt_state(self):
        self.write(self.candidate())
        for suffix in ("-wal", "-shm", "-journal"):
            journal = self.store.with_name("state.db" + suffix)
            journal.touch()
            self.observe("journal")
            journal.unlink()
        self.store.write_bytes(b"private-damaged")
        self.observe("database-header")

    def test_unsafe_entries_are_never_followed(self):
        self.write(self.candidate())
        self.pool.chmod(0o644)
        self.observe("pool-mode")
        self.pool.chmod(0o600)
        for path in (self.pool, self.folder, self.folder / ".env", self.folder / "uploads", self.folder / "SOUL.md"):
            original = self.root / "private-original"
            path.rename(original)
            path.symlink_to(original)
            self.observe("unsafe-entry")
            path.unlink()
            original.rename(path)
        os.link(self.pool, self.root / "hardlink")
        self.observe("unsafe-entry")
        (self.root / "hardlink").unlink()
        os.mkfifo(self.store)
        self.observe("unsafe-entry")

    def test_database_change_during_bridge_read(self):
        self.write(self.candidate())
        original = inv._bridge

        def change(*args):
            result = original(*args)
            # Same valid image, modified in place. No directory entry changes.
            self.other.write_bytes(self.other.read_bytes())
            os.utime(self.other, (1, 1))
            return result

        with patch.object(inv, "_bridge", change):
            self.assertEqual(spares.classify_spares(self.home).issue, "changed")

    def test_empty_pool_cannot_hide_a_late_change_to_a_real_agent(self):
        self.write()
        original = spares._databases

        def change(*args):
            original(*args)
            os.utime(self.named, (1, 1))

        with patch.object(spares, "_databases", change):
            self.assertEqual(spares.classify_spares(self.home).issue, "changed")

    def test_absence_invalidated_by_late_pool_creation(self):
        original = spares._databases

        def change(*args):
            original(*args)
            self.write()

        with patch.object(spares, "_databases", change):
            self.assertEqual(spares.classify_spares(self.home).issue, "changed")

    def test_late_changes_invalidate_the_whole_diagnosis(self):
        self.write(self.candidate())
        original = spares._databases
        for path in (self.pool, self.cfg, self.folder / "SOUL.md", self.folder / "uploads/new",
                     self.profile / "state.db", self.store, self.pool.with_suffix(".tmp")):
            before = path.read_bytes() if path.exists() else None

            def change(*args):
                original(*args)
                path.write_bytes(b"changed")

            with self.subTest(name=path.name), patch.object(spares, "_databases", change):
                self.assertEqual(spares.classify_spares(self.home).issue, "changed")
            if before is None:
                path.unlink()
            else:
                path.write_bytes(before)

    def test_replaced_ancestor_of_pinned_home(self):
        self.write(self.candidate())
        parent = self.root / "parent"
        parent.mkdir()
        home = self.home = self.home.rename(parent / "home")
        self.cfg = home / ".config/bipagents/bridge.toml"
        self.cfg.write_text(self.cfg.read_text().replace(str(self.root / "private-home"), str(home)))
        self.pool = self.cfg.with_name(self.pool.name)
        self.profile = home / ".hermes/profiles/private-agent"
        self.write(self.row())
        original = spares._databases

        def change(*args):
            original(*args)
            parent.rename(self.root / "detached")
            home.mkdir(parents=True)

        with patch.object(spares, "_databases", change):
            self.assertEqual(spares.classify_spares(home).issue, "changed")

    def test_opaque_errors_never_report_success(self):
        self.write(self.candidate())
        with patch.object(inv._Tree, "read", side_effect=PermissionError("private-path")):
            self.observe("unreadable")
        with patch.object(inv, "_state", side_effect=sqlite3.DatabaseError("private-query")):
            self.observe("database")
