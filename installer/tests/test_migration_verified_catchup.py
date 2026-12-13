"""One current authorization across captures. The independent DB is a laboratory double."""
import sqlite3
import subprocess
import sys
import unittest
from contextlib import closing
from pathlib import Path
from unittest.mock import patch

import test_migration_inventory as fixtures
import test_migration_rehearsal as initial
import test_migration_restore_evidence as evidence
from bipinstall import migration_catchup as catchup
from bipinstall import migration_pause as pause
from bipinstall import migration_restore as restore
from bipinstall import migration_restore_evidence as proof


class Supervisor(evidence.Manager):
    def suspend(self, current, candidate):
        return self.write("""UPDATE grants SET generation=generation+1, previous=destination,
                destination=?, evidence=NULL,digest=NULL WHERE account=? AND generation=? AND
                dev=? AND ino=? AND destination=? AND allowed=1 AND evidence=? AND digest=?
                AND previous IS NULL""", str(candidate), current.account, current.generation,
                *current.home_id, str(current.destination), current.evidence, current.digest) == 1

    def select(self, pending, selected):
        return self.write("""UPDATE grants SET destination=?, previous=NULL WHERE account=?
                 AND generation=? AND dev=? AND ino=? AND destination=? AND allowed=1 AND
                 previous IS NOT NULL AND ? IN (previous,destination) AND evidence IS NULL
                 AND digest IS NULL""", str(selected), pending.account, pending.generation,
                 *pending.home_id, str(pending.destination), str(selected)) == 1

    def complete(self, pending, evidence, digest):
        return self.write("""UPDATE grants SET evidence=?,digest=? WHERE account=? AND generation=?
                  AND dev=? AND ino=? AND destination=? AND allowed=1 AND previous IS NULL
                  AND evidence IS NULL AND digest IS NULL""", evidence, digest, pending.account,
                  pending.generation, *pending.home_id, str(pending.destination)) == 1


class VerifiedTests(unittest.TestCase):
    def setUp(self):
        initial.RehearsalTests.setUp(self)
        self.control = self.root / "control"
        self.owner = Supervisor(self.control)
        self.owner.write("CREATE TABLE grants(account TEXT PRIMARY KEY,generation,dev,ino,"
                         "destination,allowed,evidence,digest)")
        self.owner.enroll("lab", self.home, self.dest)
        self.owner.write("ALTER TABLE grants ADD COLUMN previous")
        self.trial = catchup.VerifiedRehearsal(self.home, self.scratch, self.manager, self.dest,
                                               account="lab", generation=1, authority=self.owner)
        self.first = self.trial.current
        self.original = fixtures.fingerprint(self.dest)
        self.next = self.root / "two"
        self.manager.calls.clear()

    def independent(self, generation, path, *, valid):
        proc = subprocess.run([sys.executable, "-IB", "-c", """
from pathlib import Path
import sys
sys.path[:0] = ['.', 'tests']
from test_migration_restore_evidence import Reader
from bipinstall.migration_restore import RestoreError
from bipinstall.migration_restore_evidence import reverify_restoration
try:
    result = reverify_restoration(Path(sys.argv[1]), account='lab', generation=int(sys.argv[2]),
                                  authority=Reader(Path(sys.argv[3])))
except RestoreError:
    sys.exit(41)
assert not result.activation_allowed
""", str(path), str(generation), str(self.control)], cwd=Path(__file__).resolve().parents[1],
                              timeout=15, capture_output=True)
        self.assertEqual(proc.returncode, 0 if valid else 41)

    def test_forget_late_attachment_and_wal_survive_restart(self):
        self.note.unlink()
        self.upload.with_name("late").write_bytes(b"late")
        with closing(sqlite3.connect(self.named)) as writer:
            writer.execute("UPDATE messages SET content='latest'")
            writer.commit()
            self.trial.rehearse_catchup(self.first, self.next)
        self.assertEqual(fixtures.fingerprint(self.dest), self.original)
        self.assertFalse((self.next / self.note.relative_to(self.home)).exists())
        self.assertEqual((self.next / self.upload.relative_to(self.home)).with_name("late").read_bytes(), b"late")
        uri = (self.next / self.named.relative_to(self.home)).as_uri() + "?immutable=1"
        with closing(sqlite3.connect(uri, uri=True)) as reader:
            self.assertEqual(reader.execute("SELECT content FROM messages").fetchall(), [("latest",)])
        self.home.rename(self.root / "offline")
        self.independent(1, self.dest, valid=False)
        self.independent(2, self.dest, valid=False)
        self.independent(2, self.next, valid=True)

    def test_noop_rotates_grant_without_transfer_then_new_change(self):
        with patch.object(restore, "restore_profiles", side_effect=AssertionError):
            same = self.trial.rehearse_catchup(self.first, self.next)
        self.assertFalse(self.next.exists())
        self.independent(1, self.dest, valid=False)
        self.independent(2, self.dest, valid=True)
        self.note.write_text("changed")
        self.trial.rehearse_catchup(same, self.next)
        self.independent(2, self.dest, valid=False)
        self.independent(3, self.next, valid=True)

    def test_stale_call_and_existing_name_leave_current_grant_intact(self):
        self.next.mkdir()
        with self.assertRaises(restore.RestoreError):
            self.trial.rehearse_catchup(self.first, self.next)
        self.assertFalse(self.manager.calls)
        self.independent(1, self.dest, valid=True)
        self.next.rmdir()
        self.trial.rehearse_catchup(self.first, self.next)
        self.manager.calls.clear()
        with self.assertRaises(restore.RestoreError):
            self.trial.rehearse_catchup(self.first, self.next)
        self.assertFalse(self.manager.calls)
        self.independent(2, self.dest, valid=True)

    def test_failed_transfer_leaves_neither_grant_readable(self):
        self.note.unlink()
        def fail(*args):
            self.independent(1, self.dest, valid=False)
            raise OSError("interruption")
        with patch.object(restore, "_transfer", fail), self.assertRaises(restore.RestoreError):
            self.trial.rehearse_catchup(self.first, self.next)
        pause.recover_pause(self.home, self.scratch, self.manager)
        self.independent(1, self.dest, valid=False)
        self.independent(2, self.next, valid=False)
        self.assertIs(self.first, self.trial.current)

    def test_revocation_at_release_blocks_confirmation(self):
        self.note.unlink()
        def revoke(action, _):
            if action == "release":
                self.owner.write("UPDATE grants SET allowed=0")
            return True
        self.manager.after = revoke
        with self.assertRaises(restore.RestoreError):
            self.trial.rehearse_catchup(self.first, self.next)
        self.assertIs(self.first, self.trial.current)
        self.independent(1, self.dest, valid=False)
        self.independent(2, self.next, valid=False)
        self.assertTrue(self.next.exists())
        self.assertFalse(self.manager.held())

    def test_identical_replacement_at_release_cannot_be_certified(self):
        import shutil
        self.note.unlink()
        def replace(action, _):
            if action == "release":
                saved = self.root / "saved"
                self.next.rename(saved)
                shutil.copytree(saved, self.next)
            return True
        self.manager.after = replace
        with self.assertRaises(restore.RestoreError):
            self.trial.rehearse_catchup(self.first, self.next)
        self.independent(2, self.next, valid=False)

    def test_identical_attachment_replaced_at_release_is_not_the_verified_file(self):
        self.note.unlink()
        def replace(action, _):
            if action == "release":
                attachment = self.next / self.upload.relative_to(self.home)
                tmp = attachment.with_name("replacement")
                tmp.write_bytes(attachment.read_bytes())
                tmp.chmod(0o400)
                tmp.replace(attachment)
            return True
        self.manager.after = replace
        with self.assertRaises(restore.RestoreError):
            self.trial.rehearse_catchup(self.first, self.next)
        self.independent(2, self.next, valid=False)
