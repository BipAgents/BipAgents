"""Offline fabricated accounts only. The SQLite manager models a trusted supervisor."""
import os
import shutil
import signal
import sqlite3
import subprocess
import sys
import unittest
from contextlib import closing
from pathlib import Path
from unittest.mock import patch

import test_migration_inventory as fixtures
import test_migration_profile_files as profiles
from bipinstall import migration_restore as restore
from bipinstall import migration_restore_evidence as proof


class Reader:
    def __init__(self, path):
        self.path = path

    def current(self, account):
        with closing(sqlite3.connect(self.path.as_uri() + "?mode=ro", uri=True)) as db:
            row = db.execute("SELECT generation, dev, ino, destination, evidence, digest "
                             "FROM grants WHERE account=? AND allowed=1", (account,)).fetchone()
        if row:
            generation, dev, ino, destination, evidence, digest = row
            return proof.Grant(account, generation, (dev, ino), Path(destination), evidence, digest)


class Manager(Reader):
    def write(self, sql, *args):
        with closing(sqlite3.connect(self.path)) as db, db:
            return db.execute(sql, args).rowcount

    def enroll(self, account, home, destination):
        info = home.stat()
        self.write("INSERT INTO grants VALUES (?,1,?,?,?,1,NULL,NULL)",
                   account, info.st_dev, info.st_ino, str(destination))

    def complete(self, pending, evidence, digest):
        return self.write("UPDATE grants SET evidence=?, digest=? WHERE account=? AND generation=? "
                          "AND dev=? AND ino=? AND destination=? AND allowed=1 "
                          "AND evidence IS NULL AND digest IS NULL",
                          evidence, digest, pending.account, pending.generation, *pending.home_id,
                          str(pending.destination)) == 1


def worker():
    # A new interpreter receives only the operation and supervisor's fixture root.
    operation, root = sys.argv[1], Path(sys.argv[2])
    control = root / "supervisor" / "control"
    target = root / "copy"
    if operation == "read":
        try:
            inventory = proof.reverify_restoration(target, account="A", generation=1, authority=Reader(control))
        except restore.RestoreError as error:
            if str(error) == "restore-evidence":
                sys.exit(41)
            raise
        assert [s.schema for s in inventory.sources] == [None, 33, 33, 34, 34]
        assert not inventory.activation_allowed
        return

    class Writer(Manager):
        def complete(self, *args):
            if operation == "before":
                os.kill(os.getpid(), signal.SIGKILL)
            result = super().complete(*args)
            if operation == "after":
                os.kill(os.getpid(), signal.SIGKILL)
            return result

    with restore.prepare_restore(root / "private-home", root) as (snapshot, ref):
        result = proof.restore_with_evidence(snapshot, ref, target, account="A", generation=1,
                                             authority=Writer(control))
        assert result == ref.inventory and not result.activation_allowed


class EvidenceTests(unittest.TestCase):
    def setUp(self):
        profiles.ProfileFilesTests.setUp(self)
        fixtures.state(self.hub / "state.db", 33)
        fixtures.state(self.project / "state.db", 34)
        self.target = self.root / "copy"
        self.control = self.root / "supervisor" / "control"
        self.control.parent.mkdir(mode=0o700)
        self.manager = Manager(self.control)
        self.manager.write("CREATE TABLE grants(account TEXT PRIMARY KEY, generation, dev, ino, "
                           "destination, allowed, evidence, digest)")
        self.manager.enroll("A", self.home, self.target)
        self.reader = Reader(self.control)

    def child(self, operation, expected=0):
        proc = subprocess.run([sys.executable, "-I", "-B", "-W", "error", "-c",
                               "import sys; sys.path[:0]=['.', 'tests']; "
                               "import test_migration_restore_evidence as t; t.worker()",
                               operation, str(self.root)], cwd=Path(__file__).resolve().parents[1],
                              timeout=15, capture_output=True)
        self.assertEqual(proc.returncode, expected)
        self.assertFalse(proc.stdout or proc.stderr)

    def publish(self, account="A"):
        with restore.prepare_restore(self.home, self.root) as (snapshot, ref):
            result = proof.restore_with_evidence(snapshot, ref, self.target, account=account,
                                                 generation=1, authority=self.manager)
            self.assertEqual(result, ref.inventory)
            return ref

    def read(self, account="A", generation=1, destination=None):
        return proof.reverify_restoration(destination or self.target, account=account,
                                          generation=generation, authority=self.reader)

    def refused(self, action, *args):
        with self.assertRaisesRegex(restore.RestoreError, "^restore-evidence$"):
            action(*args)

    def test_new_interpreters_without_source_or_snapshot(self):
        before = fixtures.fingerprint(self.home)
        self.child("publish")
        self.assertEqual(before, fixtures.fingerprint(self.home))
        shutil.rmtree(self.home)
        self.assertEqual(set(self.root.iterdir()), {self.target, self.control.parent})
        before = fixtures.fingerprint(self.root)
        self.child("read")
        self.child("read")
        self.assertEqual(before, fixtures.fingerprint(self.root))

    def test_killed_after_rename_before_confirmation_cannot_adopt(self):
        self.child("before", -signal.SIGKILL)
        self.assertTrue(self.target.is_dir())
        self.assertIsNone(self.reader.current("A").digest)
        self.child("read", 41)
        self.refused(self.publish)
        self.assertIsNone(self.reader.current("A").evidence)

    def test_killed_after_confirmation_can_reverify(self):
        self.child("after", -signal.SIGKILL)
        shutil.rmtree(self.home)
        self.child("read")

    def test_reference_round_trip_and_no_profile_contents(self):
        ref = self.publish()
        grant = self.reader.current("A")
        self.assertEqual(proof._decode(grant)[0], ref)
        self.assertNotIn("private-", repr(grant))
        for value in (b"private-settings", b"private-body", b"private-placeholder", bytes(self.root)):
            self.assertNotIn(value, grant.evidence)
        self.assertEqual(self.read(), ref.inventory)
        self.refused(self.read, "A", True)
        self.refused(self.read, "A", 2)
        self.refused(self.read, "B")

    def test_other_home_and_wrong_destination_before_publication(self):
        self.manager.enroll("B", self.root, self.target)
        self.manager.enroll("C", self.home, self.root / "elsewhere")
        self.refused(self.publish, "B")
        self.refused(self.publish, "C")
        self.assertFalse(self.target.exists())

    def test_replay_under_another_account_or_generation(self):
        self.publish()
        self.manager.write("UPDATE grants SET account='B'")
        self.refused(self.read, "B")
        self.manager.write("UPDATE grants SET account='A', generation=2")
        self.child("read", 41)
        self.refused(self.read, "A", 2)

    def test_absence_revocation_and_forget(self):
        self.publish()
        self.manager.write("UPDATE grants SET allowed=0")
        self.child("read", 41)
        self.manager.write("DELETE FROM grants")
        self.child("read", 41)
        self.control.unlink()
        self.child("read", 41)
        self.assertFalse(self.control.exists())

    def test_revocation_at_completion(self):
        complete = self.manager.complete

        def revoke(*args):
            self.manager.write("UPDATE grants SET allowed=0")
            return complete(*args)

        with patch.object(self.manager, "complete", revoke):
            self.refused(self.publish)
        self.assertTrue(self.target.is_dir())
        self.manager.write("UPDATE grants SET allowed=1")
        self.refused(self.read)

    def test_revoked_after_cold_verification(self):
        self.publish()
        verify = restore.verify_restoration

        def revoke(*args):
            result = verify(*args)
            self.manager.write("UPDATE grants SET allowed=0")
            return result

        with patch.object(restore, "verify_restoration", revoke):
            self.refused(self.read)
        self.assertIsNone(self.reader.current("A"))

    def test_altered_evidence_rejected_before_decode(self):
        self.publish()
        grant = self.reader.current("A")
        for data in (None, b"", grant.evidence[:-1], grant.evidence.replace(b"private-", b"altered-")):
            self.manager.write("UPDATE grants SET evidence=?", data)
            with patch.object(proof.json, "loads", wraps=proof.json.loads) as decode:
                self.refused(self.read)
                decode.assert_not_called()
        self.manager.write("UPDATE grants SET evidence=?, digest=NULL", grant.evidence)
        self.refused(self.read)

    def test_target_cannot_supply_a_missing_proof(self):
        self.publish()
        shutil.move(self.control, self.target / "control")
        self.child("read", 41)
        self.assertFalse(self.control.exists())

    def test_byte_identical_substitution_and_moved_target(self):
        # ext4 can immediately reuse the inode of the deleted snapshot root.
        # Keep it allocated until the replacement exists so this case really
        # reaches the independent identity check, even on a fresh filesystem.
        with restore.prepare_restore(self.home, self.root) as (snapshot, reference):
            result = proof.restore_with_evidence(snapshot, reference, self.target, account="A",
                                                 generation=1, authority=self.manager)
            self.assertEqual(result, reference.inventory)
            moved = self.root / "moved"
            self.target.rename(moved)
            self.refused(self.read, "A", 1, moved)
            self.target.symlink_to(moved)
            self.refused(self.read)
            self.target.unlink()
            shutil.copytree(moved, self.target)
            info = self.target.lstat()
            self.assertNotEqual((info.st_dev, info.st_ino), reference.snapshot_stamp[:2])
        self.assertFalse(snapshot.root.exists())
        self.assertEqual(restore.verify_restoration(self.target, reference), reference.inventory)
        self.child("read", 41)

    def test_the_snapshot_itself_is_never_an_independent_restore(self):
        with restore.prepare_restore(self.home, self.root) as (snapshot, reference):
            with self.assertRaisesRegex(restore.RestoreError, "^overlap$"):
                restore.verify_restoration(snapshot.root, reference)

    def test_same_bytes_new_inode_inside_tree(self):
        reference = self.publish()
        path = self.target / self.named.relative_to(self.home)
        other = self.root / "replacement"
        shutil.copy2(path, other)
        other.replace(path)
        self.assertEqual(restore.verify_restoration(self.target, reference), reference.inventory)
        self.child("read", 41)

    def test_late_directory_swap(self):
        self.publish()
        verify = restore.verify_restoration

        def swap(*args):
            result = verify(*args)
            moved = self.root / "moved"
            self.target.rename(moved)
            shutil.copytree(moved, self.target)
            return result

        with patch.object(restore, "verify_restoration", swap):
            self.refused(self.read)

    def test_substitution_during_final_authority_read(self):
        self.publish()
        current = self.reader.current
        calls = 0

        def swap(account):
            nonlocal calls
            calls += 1
            if calls == 2:
                moved = self.root / "moved"
                self.target.rename(moved)
                shutil.copytree(moved, self.target)
            return current(account)

        with patch.object(self.reader, "current", swap):
            self.refused(self.read)
        self.assertEqual(calls, 2)

    def test_profile_damage_reaches_cold_check(self):
        self.publish()
        path = self.target / self.profile.relative_to(self.home) / "memories/USER.md"
        path.write_bytes(b"x" * path.stat().st_size)
        with patch.object(restore, "verify_restoration", wraps=restore.verify_restoration) as verify:
            self.refused(self.read)
            verify.assert_called_once()
        self.child("read", 41)

    def test_valid_database_changed_with_same_counts(self):
        self.publish()
        fixtures.sql(self.target / self.named.relative_to(self.home), "UPDATE messages SET content='edited'")
        self.child("read", 41)

    def test_no_sensitive_error_from_authority(self):
        with patch.object(self.reader, "current", side_effect=OSError("private-error")):
            self.refused(self.read)
