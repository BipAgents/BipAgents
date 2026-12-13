"""Exercise the paused database stage on fabricated 1.2 homes only."""
import os
import sqlite3
import subprocess
import sys
import unittest
from contextlib import closing
from unittest.mock import patch

import test_migration_inventory as fixtures
from bipinstall import migration_inventory as mi
from bipinstall import migration_snapshot as ms


class SnapshotTests(unittest.TestCase):
    setUp = fixtures.InventoryTests.setUp

    def snapshot(self):
        return ms.snapshot_databases(self.home, self.root)

    def rejected(self):
        before = fixtures.fingerprint(self.home)
        with self.assertRaises(ms.SnapshotError) as error:
            with self.snapshot():
                self.fail("unexpected database set")
        self.assertNotIn("private-", str(error.exception))
        self.assertEqual(before, fixtures.fingerprint(self.home))
        self.assertEqual(list(self.root.iterdir()), [self.home])

    def test_closed_databases_and_optional_gateways(self):
        fixtures.state(self.hub / "state.db", 33)
        fixtures.state(self.project / "state.db", 34)
        before = fixtures.fingerprint(self.home)
        expected = mi.inventory(self.home)
        with self.snapshot() as snap:
            self.assertEqual(snap.inventory, expected)
            self.assertFalse(snap.inventory.activation_allowed)
            self.assertNotIn("private-", repr(snap))
            files = [p for p in snap.root.rglob("*") if p.is_file()]
            self.assertEqual(len(files), 5)
            for file in files:
                self.assertEqual(file.stat().st_mode & 0o777, 0o600)
                self.assertEqual(file.read_bytes(), (self.home / file.relative_to(snap.root)).read_bytes())
        self.assertFalse(snap.root.exists())
        self.assertEqual(before, fixtures.fingerprint(self.home))

    def test_committed_only_on_all_three_wals(self):
        with closing(sqlite3.connect(self.bridge)) as bridge, closing(sqlite3.connect(self.named)) as hub, \
                closing(sqlite3.connect(self.other)) as project:
            bridge.execute("UPDATE threads SET version=42")
            bridge.commit()
            for db in hub, project:
                db.execute("UPDATE messages SET content='committed'")
                db.commit()
                db.execute("UPDATE messages SET content='pending'")
            self.assertEqual(mi.inventory(self.home).issue, "journal")
            before = fixtures.fingerprint(self.home)
            with self.snapshot() as snap:
                for original in self.named, self.other, self.bridge:
                    restored = snap.root / original.relative_to(self.home)
                    self.assertFalse(restored.with_name(restored.name + "-wal").exists())
                    with closing(sqlite3.connect(restored.as_uri() + "?immutable=1", uri=True)) as db:
                        if original == self.bridge:
                            self.assertEqual(db.execute("SELECT version FROM threads").fetchall(), [(42,), (42,)])
                        else:
                            self.assertEqual(db.execute("SELECT content FROM messages").fetchall(), [("committed",)])
            self.assertEqual(before, fixtures.fingerprint(self.home))

    def test_unclean_exit_rebuilt_index_and_repeatable_recovery(self):
        for db in self.named, self.other:
            subprocess.run([sys.executable, "-IB", "-c", """
import os, sqlite3, sys
db = sqlite3.connect(sys.argv[1])
db.execute("PRAGMA wal_autocheckpoint=0")
for n in range(3):
    db.execute("UPDATE messages SET content=?", (str(n),))
    db.commit()
db.execute("UPDATE messages SET content='not committed'")
os._exit(0)
""", str(db)], check=True, timeout=10)
        # One surviving index and one missing index. Neither may be required.
        self.named.with_name("state.db-shm").unlink()
        before = fixtures.fingerprint(self.home)
        for _ in range(2):
            with self.snapshot() as snap:
                for db in self.named, self.other:
                    recovered = snap.root / db.relative_to(self.home)
                    with closing(sqlite3.connect(recovered.as_uri() + "?immutable=1", uri=True)) as reader:
                        self.assertEqual(reader.execute("SELECT content FROM messages").fetchall(), [("2",)])
            self.assertEqual(before, fixtures.fingerprint(self.home))

    def test_readonly_inputs_and_no_sqlite_open_against_source(self):
        for source in self.named, self.other, self.bridge:
            source.chmod(0o400)
        before = fixtures.fingerprint(self.home)
        real = sqlite3.connect

        def isolated(path, *args, **kwargs):
            if path != ":memory:":
                self.assertTrue(str(path).startswith(self.root.as_uri() + "/"))
                self.assertFalse(str(path).startswith(self.home.as_uri() + "/"))
            return real(path, *args, **kwargs)

        with patch.object(sqlite3, "connect", isolated), self.snapshot() as snap:
            self.assertEqual(len(snap.inventory.sources), 3)
        self.assertEqual(before, fixtures.fingerprint(self.home))

    def test_refuse_new_sidecar_after_plan(self):
        real = ms._copy

        def copy(*args):
            real(*args)
            self.other.with_name("state.db-wal").touch()

        with patch.object(ms, "_copy", copy):
            with self.assertRaisesRegex(ms.SnapshotError, "changed"):
                with self.snapshot():
                    self.fail()
        self.assertEqual(list(self.root.iterdir()), [self.home])

    def test_refuse_damaged_wal_even_if_main_database_is_valid(self):
        # Fabricate a frozen copy, never modify a live journal.
        with closing(sqlite3.connect(self.named)) as db:
            db.execute("UPDATE sessions SET hidden=1")
            db.commit()
            wal = self.named.with_name("state.db-wal")
            raw = wal.read_bytes()
        for bad in (raw[:-1], raw[:-1] + bytes([raw[-1] ^ 1]), raw[:32], raw + raw, b"invalid"):
            with self.subTest(length=len(bad)):
                wal.write_bytes(bad)
                self.rejected()

    def test_journal_and_orphan_and_unsafe_sidecars(self):
        for path in (self.named.with_name("state.db-journal"), self.hub / "state.db-wal",
                     self.other.with_name("state.db-shm")):
            path.touch()
            self.rejected()
            path.unlink()
        self.named.with_name("state.db-wal").symlink_to(self.bridge)
        self.rejected()

    def test_no_personal_or_unclassified_data(self):
        with patch.object(ms, "_copy", side_effect=AssertionError):
            self.record.write_text('{"preexisting":true}')
            self.rejected()
            self.record.unlink()
            self.cfg.with_name("spare-agents.json").write_text('[{"id":"private-spare"}]')
            self.rejected()

    def test_fail_before_yield_if_source_changes_during_copy(self):
        real = ms._copy
        for source in (self.named, self.other, self.cfg):
            def copy(*args):
                real(*args)
                os.utime(source, ns=(1, 1))
            with patch.object(ms, "_copy", copy):
                with self.assertRaisesRegex(ms.SnapshotError, "changed"):
                    with self.snapshot():
                        self.fail()
                self.assertEqual(list(self.root.iterdir()), [self.home])

    def test_checked_against_bridge_after_wal_replay(self):
        with closing(sqlite3.connect(self.bridge)) as db:
            db.execute("UPDATE thread_segments SET session_id='missing'")
            db.commit()
            self.rejected()

    def test_failure_does_not_leave_a_partial_set(self):
        with patch.object(ms, "_copy", side_effect=OSError("private-path")):
            self.rejected()
        with self.assertRaisesRegex(RuntimeError, "caller"):
            with self.snapshot() as snap:
                raise RuntimeError("caller")
        self.assertFalse(snap.root.exists())

    def test_private_stage_must_be_separate(self):
        for folder in (self.home, self.cfg.parent, self.root):
            folder.chmod(0o755 if folder == self.root else 0o700)
            with self.assertRaises(ms.SnapshotError):
                with ms.snapshot_databases(self.home, folder):
                    self.fail()
