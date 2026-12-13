"""Simulated external authority and services, real SQLite, independent process."""
import unittest
from unittest.mock import patch

import test_migration_inventory as fixtures
import test_migration_pause as services
import test_migration_restore_evidence as evidence
from bipinstall import migration_restore as restore
from bipinstall import migration_restore_evidence as proof
from bipinstall import migration_snapshot as snap


class RestartTests(unittest.TestCase):
    def setUp(self):
        services.PauseTests.setUp(self)
        fixtures.state(self.hub / "state.db", 33)
        fixtures.state(self.project / "state.db", 34)
        self.control = self.root / "supervisor" / "control"
        self.control.parent.mkdir(mode=0o700)
        self.authority = evidence.Manager(self.control)
        self.authority.write("CREATE TABLE grants(account TEXT PRIMARY KEY, generation, dev, ino, "
                             "destination, allowed, evidence, digest)")
        self.target = self.root / "copy"
        self.authority.enroll("A", self.home, self.target)

    def copy(self, account="A", generation=1):
        return proof.rehearse_with_evidence(self.home, self.scratch, self.manager, self.target,
                                              account=account, generation=generation, authority=self.authority)

    def test_one_capture_resume_then_independent_process_and_revocation(self):
        before = fixtures.fingerprint(self.home)
        complete = self.authority.complete

        def confirm(*args):
            services.PauseTests.assert_restored(self)
            return complete(*args)

        with patch.object(self.authority, "complete", confirm), \
                patch.object(snap, "snapshot_databases", wraps=snap.snapshot_databases) as capture:
            self.assertFalse(self.copy().activation_allowed)
            self.assertEqual(capture.call_count, 1)
        self.assertEqual(before, fixtures.fingerprint(self.home))
        self.assertEqual(list(self.scratch.iterdir()), [])
        self.home.rename(self.root / "offline")
        evidence.EvidenceTests.child(self, "read")
        self.authority.write("UPDATE grants SET allowed=0")
        evidence.EvidenceTests.child(self, "read", 41)

    def test_wrong_owner_or_generation_never_stops_a_writer(self):
        for account, generation in (("other", 1), ("A", 2)):
            with self.assertRaises(restore.RestoreError):
                self.copy(account, generation)
        self.authority.write("UPDATE grants SET ino=ino+1")
        with self.assertRaises(restore.RestoreError):
            self.copy()
        self.assertFalse(self.manager.calls)
        self.assertFalse(self.target.exists())

    def test_generation_changes_during_capture(self):
        def change(action, names):
            if action == "release":
                self.authority.write("UPDATE grants SET generation=2")
            return True

        self.manager.after = change
        with self.assertRaises(restore.RestoreError):
            self.copy()
        services.PauseTests.assert_restored(self)
        self.assertFalse(self.target.exists())
        self.assertIsNone(self.authority.current("A").evidence)

    def test_prior_confirmation_never_authorizes_recreation(self):
        self.copy()
        self.target.rename(self.root / "moved")
        self.manager.calls.clear()
        with self.assertRaises(restore.RestoreError):
            self.copy()
        self.assertFalse(self.manager.calls)
        self.assertFalse(self.target.exists())
