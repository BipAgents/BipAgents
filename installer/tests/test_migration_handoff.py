"""Simulated producers only, real installer profile files and SQLite snapshots."""
from contextlib import closing
import sqlite3
import unittest

import test_migration_verified_catchup as verified
import test_migration_pause as services
from bipinstall import migration_pause as pause
from bipinstall import migration_restore_evidence as proof
from bipinstall import migration_restore as restore
from bipinstall import migration_handoff as handoff


class Handoff(unittest.TestCase):
    setUp = verified.VerifiedTests.setUp

    def test_one_pause_through_observation(self):
        def read_only():
            self.assertTrue(self.manager.held())
            self.assertFalse(self.manager.running())
            self.assertEqual(list(self.scratch.iterdir()), [self.record_path])
            self.assertEqual(self.note.read_bytes(), (self.dest / self.note.relative_to(self.home)).read_bytes())
            self.called += 1
        self.called = 0
        self.assertIsNone(handoff.rehearse(self.trial, self.first, read_only))
        self.assertEqual(self.called, 1)
        self.assertEqual(len(self.manager.targets("hold")), 1)
        self.assertEqual(len(self.manager.targets("release")), 1)
        services.PauseTests.assert_restored(self)

    def test_late_write_after_release_requires_another_copy(self):
        def late(action, _):
            if action == "release":
                self.note.write_bytes(b"latest")
            return True
        self.manager.after = late
        second = self.trial.rehearse_catchup(self.first, self.next)
        self.manager.after = lambda *_: True
        self.assertEqual(second.destination, self.dest)
        self.assertFalse(proof.reverify_restoration(self.dest, account="lab", generation=2,
                                                   authority=self.owner).activation_allowed)
        with self.assertRaisesRegex(restore.RestoreError, "catchup-required"):
            handoff.rehearse(self.trial, second, self.fail)
        services.PauseTests.assert_restored(self)
        third = self.trial.rehearse_catchup(second, self.next)
        handoff.rehearse(self.trial, third,
                         lambda: self.assertEqual((self.next / self.note.relative_to(self.home)).read_bytes(), b"latest"))
        self.assertEqual((self.dest / self.note.relative_to(self.home)).read_bytes(), b"before")

    def test_database_wal(self):
        with closing(sqlite3.connect(self.named)) as writer:
            writer.execute("PRAGMA journal_mode=WAL")
            writer.execute("UPDATE messages SET content='later'")
            writer.commit()
            with self.assertRaisesRegex(restore.RestoreError, "catchup-required"):
                handoff.rehearse(self.trial, self.first, self.fail)
            services.PauseTests.assert_restored(self)

    def test_revoked_before_stop(self):
        self.owner.write("UPDATE grants SET allowed=0")
        with self.assertRaises(restore.RestoreError):
            handoff.rehearse(self.trial, self.first, self.fail)
        self.assertFalse(self.manager.calls)

    def test_previous_receipt_even_if_bytes_identical(self):
        self.trial.rehearse_catchup(self.first, self.next)
        self.manager.calls.clear()
        with self.assertRaises(restore.RestoreError):
            handoff.rehearse(self.trial, self.first, self.fail)
        self.assertFalse(self.manager.calls)

    def test_changed_during_consumer_retains_hold(self):
        with self.assertRaises(restore.RestoreError):
            handoff.rehearse(self.trial, self.first, lambda: self.note.write_bytes(b"during"))
        self.assertTrue(self.manager.held())
        self.assertFalse(self.manager.running())
        pause.recover_pause(self.home, self.scratch, self.manager)
        services.PauseTests.assert_restored(self)

    def test_revoked_during_consumer_retains_hold(self):
        with self.assertRaises(restore.RestoreError):
            handoff.rehearse(self.trial, self.first, lambda: self.owner.write("UPDATE grants SET allowed=0"))
        self.assertTrue(self.manager.held())
        self.assertFalse(self.manager.running())

    def test_replaced_copy_during_consumer(self):
        def replace():
            p = self.dest / self.note.relative_to(self.home)
            temp = p.with_name("new")
            temp.write_bytes(p.read_bytes())
            temp.chmod(0o600)
            temp.replace(p)
        with self.assertRaises(restore.RestoreError):
            handoff.rehearse(self.trial, self.first, replace)
        self.assertTrue(self.manager.held())

    def test_consumer_failure_has_no_automatic_resume(self):
        def fail():
            raise InterruptedError()
        with self.assertRaises(restore.RestoreError):
            handoff.rehearse(self.trial, self.first, fail)
        self.assertTrue(self.manager.held())
        self.assertFalse(self.manager.running())

    def test_brief_restart_even_if_currently_idle(self):
        def advance():
            self.manager.revision += 2
        with self.assertRaises(pause.PauseError):
            handoff.rehearse(self.trial, self.first, advance)
        self.assertTrue(self.manager.held())

    def test_substitution_during_fresh_capture_never_reaches_observer(self):
        from unittest.mock import patch
        original = handoff.catchup._changed
        seen = []

        def substitute(previous, fresh):
            path = self.dest / self.note.relative_to(self.home)
            temp = path.with_name("new")
            temp.write_bytes(path.read_bytes())
            temp.chmod(0o600)
            temp.replace(path)
            return original(previous, fresh)

        with patch.object(handoff.catchup, "_changed", substitute), self.assertRaises(restore.RestoreError):
            handoff.rehearse(self.trial, self.first, lambda: seen.append(True))
        self.assertFalse(seen)
        self.assertTrue(self.manager.held())
