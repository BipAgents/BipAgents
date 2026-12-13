"""One real, offline snapshot across both stages, simulated service manager."""
import sqlite3
import unittest
from contextlib import closing
from unittest.mock import patch

import test_migration_inventory as fixtures
import test_migration_pause as services
from bipinstall import migration_pause as pause
from bipinstall import migration_restore as restore
from bipinstall import migration_snapshot as snap


class RehearsalTests(unittest.TestCase):
    def setUp(self):
        services.PauseTests.setUp(self)
        self.dest = self.root / "independent"
        self.note = self.profile / "memories" / "USER.md"
        self.note.parent.mkdir()
        self.note.write_text("before")
        self.upload = self.other.parent / "uploads" / "example.dat"
        self.upload.parent.mkdir()
        self.upload.write_bytes(b"independent project")
        self.upload.chmod(0o400)

    def run_copy(self):
        return pause.rehearse_restoration(self.home, self.scratch, self.manager, self.dest)

    def resumed(self):
        services.PauseTests.assert_restored(self)
        self.assertCountEqual(self.manager.targets("start"), services.ACTIVE)
        self.assertCountEqual(self.manager.targets("stop"), services.ACTIVE)
        self.assertEqual(list(self.scratch.iterdir()), [])

    def test_one_snapshot_then_online_during_transfer(self):
        real = restore.restore_profiles
        snapshots = []

        def transfer(snapshot, ref, destination):
            self.assertFalse(self.manager.held())
            self.assertEqual(self.manager.running(), services.ACTIVE)
            snapshots.append(snapshot.root)
            # Writes after the freeze belong to the live account, never the copy.
            self.note.write_text("after")
            return real(snapshot, ref, destination)

        with closing(sqlite3.connect(self.named)) as db:
            db.execute("UPDATE messages SET content='from WAL'")
            db.commit()
            with patch.object(restore, "restore_profiles", transfer), \
                    patch.object(snap, "snapshot_databases", wraps=snap.snapshot_databases) as create:
                ref = self.run_copy()
                self.assertEqual(create.call_count, 1)
        self.resumed()
        self.assertEqual(len(snapshots), 1)
        self.assertFalse(snapshots[0].exists())
        self.assertEqual(self.note.read_text(), "after")
        self.assertEqual((self.dest / self.note.relative_to(self.home)).read_text(), "before")
        upload = self.dest / self.upload.relative_to(self.home)
        self.assertEqual(upload.read_bytes(), b"independent project")
        self.assertEqual(upload.stat().st_mode & 0o777, 0o400)
        with closing(sqlite3.connect((self.dest / self.named.relative_to(self.home)).as_uri()
                                    + "?immutable=1", uri=True)) as reader:
            self.assertEqual(reader.execute("SELECT content FROM messages").fetchall(), [("from WAL",)])
        self.assertEqual([s.schema for s in ref.inventory.sources], [None, 33, 34])
        self.assertFalse(restore.verify_restoration(self.dest, ref).activation_allowed)

    def test_restart_before_resume_rejects_even_verified_snapshot(self):
        real = restore._verify

        def transient(*args, **kwargs):
            result = real(*args, **kwargs)
            self.manager.revision += 2
            return result

        with patch.object(restore, "_verify", transient), \
                patch.object(restore, "restore_profiles", side_effect=AssertionError):
            with self.assertRaises(pause.PauseError):
                self.run_copy()
        self.assertFalse(self.dest.exists())
        self.assertTrue(self.manager.held())
        self.assertFalse(self.manager.running())
        self.assertEqual(list(self.scratch.iterdir()), [self.record_path])

    def test_resume_failure_discards_snapshot_and_requires_recovery(self):
        self.manager.before = lambda action, names: action != "start"
        with self.assertRaises(pause.PauseError):
            self.run_copy()
        self.assertFalse(self.dest.exists())
        self.assertTrue(self.manager.held())
        self.assertEqual(list(self.scratch.iterdir()), [self.record_path])
        self.manager.before = lambda *_: True
        pause.recover_pause(self.home, self.scratch, self.manager)
        services.PauseTests.assert_restored(self)
        self.assertFalse(self.dest.exists())

    def test_source_error_keeps_hold_until_explicit_recovery(self):
        self.note.unlink()
        self.note.symlink_to(self.upload)
        with self.assertRaises(restore.RestoreError):
            self.run_copy()
        self.assertFalse(self.dest.exists())
        self.assertTrue(self.manager.held())
        self.assertFalse(self.manager.running())
        pause.recover_pause(self.home, self.scratch, self.manager)
        self.resumed()

    def test_interrupted_transfer_leaves_account_running(self):
        before = fixtures.fingerprint(self.home)
        with patch.object(restore, "_transfer", side_effect=OSError("private-path")):
            with self.assertRaises(restore.RestoreError):
                self.run_copy()
        self.resumed()
        self.assertEqual(before, fixtures.fingerprint(self.home))
        self.assertFalse(self.dest.exists())

    def test_invalid_destination_never_stops_the_account(self):
        for dest in (self.home / "extra", self.scratch / "extra", self.note, self.root / "absent" / "extra"):
            self.dest = dest
            with self.subTest(dest=dest.name), self.assertRaises(restore.RestoreError):
                self.run_copy()
        self.assertFalse(self.manager.calls)
        self.assertEqual(self.note.read_text(), "before")

    def test_changed_destination_detected_on_independent_read(self):
        real = restore.restore_profiles

        def damage(*args):
            result = real(*args)
            (self.dest / self.note.relative_to(self.home)).write_text("wrong")
            return result

        with patch.object(restore, "restore_profiles", damage):
            with self.assertRaises(restore.RestoreError):
                self.run_copy()
        self.resumed()
        self.assertEqual(self.note.read_text(), "before")
