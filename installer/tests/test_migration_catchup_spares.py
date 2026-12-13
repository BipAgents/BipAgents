"""One synthetic home, two independent supervisors, no combined migration grant."""
import json
import stat
import subprocess
import sys
import unittest
from dataclasses import asdict
from pathlib import Path
from unittest.mock import patch

import test_migration_inventory as fixtures
import test_migration_pause as services
import test_migration_rehearsal as initial
import test_migration_restore_evidence as external
import test_migration_spare_preservation as preservation
import test_migration_spares as pool
import test_migration_verified_catchup as verified
from bipinstall import migration_catchup as catchup
from bipinstall import migration_inventory as inv
from bipinstall import migration_pause as pause
from bipinstall import migration_restore as restore
from bipinstall import migration_restore_evidence as proof
from bipinstall import migration_spare_preservation as keep
from bipinstall import migration_spares as spares


def restart(root, operation):
    if operation == "recover":
        # Only the simulated manager persists here. No Copy or Rehearsal survives.
        state = json.loads((root / "services.json").read_text())
        manager = services.Manager(root / "private-home")
        manager.revision = state["revision"]
        manager.units = {name: pause.Unit(**unit) for name, unit in state["units"].items()}
        try:
            pause.recover_pause(manager.home, root / "protected", manager)
        except pause.PauseError:
            assert not manager.calls
            sys.exit(41)
        assert not manager.held() and manager.running() == services.ACTIVE
        resumed = manager.targets("start")
        active = {name for name, unit in state["units"].items() if unit["active"] == "active"}
        assert len(resumed) == len(set(resumed)) and set(resumed) == services.ACTIVE - active
        return
    try:
        result = keep.reverify_spares(root / "support/copy", account="lab", generation=2,
                                      authority=preservation.Reader(root / "reserve-control"))
    except keep.PreservationError:
        sys.exit(41)
    assert not result.activation_allowed


class CombinedTests(unittest.TestCase):
    candidate = pool.SpareTests.candidate
    row = pool.SpareTests.row
    write = pool.SpareTests.write
    independent = verified.VerifiedTests.independent

    def setUp(self):
        initial.RehearsalTests.setUp(self)
        self.home.chmod(0o700)
        self.cfg.write_text("cloud = true\n" + self.cfg.read_text())
        self.pool = self.cfg.with_name("spare-agents.json")
        self.spare = self.profile.parent / pool.ONE
        self.next = self.root / "two"
        self.control = self.root / "control"
        self.owner = verified.Supervisor(self.control)
        self.target = self.root / "support/copy"
        self.target.parent.mkdir(mode=0o700)
        self.lab = preservation.Manager(self.root / "reserve-control")
        for authority, path in ((self.owner, self.dest), (self.lab, self.target)):
            authority.write("CREATE TABLE grants(account TEXT PRIMARY KEY,generation,dev,ino,"
                            "destination,allowed,evidence,digest)")
            authority.enroll("lab", self.home, path)
        self.owner.write("ALTER TABLE grants ADD COLUMN previous")
        self.lab.write("CREATE TABLE support(dev, ino)")
        info = self.target.parent.stat()
        self.lab.write("INSERT INTO support VALUES (?,?)", info.st_dev, info.st_ino)
        self.lab.write("UPDATE grants SET generation=2")

    def begin(self):
        self.trial = catchup.VerifiedRehearsal(self.home, self.scratch, self.manager, self.dest,
                                               account="lab", generation=1, authority=self.owner)
        self.first = self.trial.current
        self.original = fixtures.fingerprint(self.dest)
        self.manager.calls.clear()
        self.note.write_text("late")

    def save(self):
        return keep.preserve_spares(self.home, self.target, account="lab", generation=2,
                                    authority=self.lab)

    def child(self, operation, *, valid):
        if operation == "recover":
            state = asdict(self.manager.observe())
            (self.root / "services.json").write_text(json.dumps(state, default=str))
        proc = subprocess.run([sys.executable, "-IB", "-W", "error", "-c",
                               "import sys; sys.path[:0] = ['.', 'tests']; "
                               "from pathlib import Path; from test_migration_catchup_spares import restart; "
                               "restart(Path(sys.argv[1]), sys.argv[2])", str(self.root), operation],
                              cwd=Path(__file__).resolve().parents[1], timeout=15, capture_output=True)
        self.assertEqual(proc.returncode, 0 if valid else 41)
        self.assertFalse(proc.stdout or proc.stderr)

    def test_spare_grant_cannot_start_verified_restoration(self):
        with self.assertRaises(restore.RestoreError):
            catchup.VerifiedRehearsal(self.home, self.scratch, self.manager, self.target,
                                      account="lab", generation=2, authority=self.lab)
        self.assertFalse(self.manager.calls)
        self.assertFalse(self.target.exists())
        self.assertIsNone(self.lab.current("lab").evidence)

    def test_spare_grant_cannot_publish_an_ordinary_snapshot(self):
        with restore.prepare_restore(self.home, self.scratch) as (snapshot, ref):
            with self.assertRaises(restore.RestoreError):
                proof.restore_with_evidence(snapshot, ref, self.target, account="lab",
                                            generation=2, authority=self.lab)
        self.assertFalse(self.target.exists())
        self.assertIsNone(self.lab.current("lab").evidence)

    def test_ordinary_grant_cannot_preserve_even_with_matching_scope(self):
        self.write(self.candidate())
        ordinary = external.Manager(self.lab.path)
        with self.assertRaisesRegex(keep.PreservationError, "^fixture-proof$"):
            keep.preserve_spares(self.home, self.target, account="lab", generation=2,
                                 authority=ordinary)
        self.assertFalse(list(self.target.parent.iterdir()))
        self.assertIsNone(self.lab.current("lab").evidence)

    def test_catchup_then_frozen_spares_are_independent_past_captures(self):
        self.begin()
        latest = self.trial.rehearse_catchup(self.first, self.next)
        self.assertFalse(latest.reference.inventory.activation_allowed)
        self.assertEqual((self.next / self.note.relative_to(self.home)).read_text(), "late")
        self.assertEqual(fixtures.fingerprint(self.dest), self.original)

        # A later freeze, deliberately with the same account and generation.
        self.note.write_text("after catch-up")
        self.write(self.candidate())
        self.candidate("unlisted")
        history = self.spare / "state.db"
        fixtures.state(history, 34, pool.ONE)
        fixtures.sql(history, "UPDATE sessions SET hidden=1, archived=1")
        (self.spare / "uploads/nested/empty").mkdir(parents=True)
        (self.spare / "uploads/nested/blob").write_bytes(b"\x00\xff")
        (self.spare / "SOUL.md").chmod(0o400)
        before = fixtures.fingerprint(self.home)
        self.assertFalse(self.save().activation_allowed)
        expected = {self.pool}
        for folder in (self.spare, self.profile.parent / "unlisted"):
            expected.update([folder, *folder.rglob("*")])
        paths = {p.relative_to(self.home) for p in expected}
        paths |= {parent for p in paths for parent in p.parents if parent != Path()}
        self.assertEqual({p.relative_to(self.target) for p in self.target.rglob("*")}, paths)
        for path in paths:
            src, dst = self.home / path, self.target / path
            self.assertFalse(src.samefile(dst))
            self.assertEqual(src.is_dir(), dst.is_dir())
            mode = 0o700 if src.is_dir() else stat.S_IMODE(src.stat().st_mode) & 0o600
            self.assertEqual(stat.S_IMODE(dst.stat().st_mode), mode)
            if src.is_file():
                self.assertTrue(src.read_bytes() == dst.read_bytes())

        self.assertIsNone(inv.inventory(self.home).sources)
        self.assertEqual(spares.classify_spares(self.home).issue, "unlisted-profile")
        self.manager.calls.clear()
        with self.assertRaises(restore.RestoreError):
            self.trial.rehearse_catchup(latest, self.root / "three")
        self.assertFalse(self.manager.calls)
        self.assertFalse((self.root / "three").exists())
        self.assertEqual(before, fixtures.fingerprint(self.home))
        self.assertEqual((self.next / self.note.relative_to(self.home)).read_text(), "late")
        self.home.rename(self.root / "offline")
        self.independent(1, self.dest, valid=False)
        self.independent(2, self.next, valid=True)
        self.child("read", valid=True)

        # Neither confirmation substitutes for the other, nor for a lost witness.
        before = fixtures.fingerprint(self.target)
        self.lab.write("DELETE FROM grants")
        self.child("read", valid=False)
        self.independent(2, self.next, valid=True)
        self.assertEqual(before, fixtures.fingerprint(self.target))
        self.owner.write("DELETE FROM grants")
        self.independent(2, self.next, valid=False)

    def test_unlisted_take_alone_blocks_catchup_before_suspension(self):
        self.begin()
        self.candidate()
        self.assertFalse(self.pool.exists())
        self.assertFalse(self.save().activation_allowed)
        with self.assertRaisesRegex(restore.RestoreError, "^unknown-profile$"):
            self.trial.rehearse_catchup(self.first, self.next)
        self.assertFalse(self.manager.calls)
        self.assertFalse(self.next.exists())
        self.independent(1, self.dest, valid=True)
        self.child("read", valid=True)

    def test_spare_appears_at_first_restart_no_adoption_or_blind_resume(self):
        self.begin()

        def take(action, names):
            if action == "start" and not self.spare.exists():
                self.write(self.candidate())
            return True

        self.manager.after = take
        with self.assertRaises(pause.PauseError):
            self.trial.rehearse_catchup(self.first, self.next)
        self.assertTrue(self.manager.held())
        self.assertEqual(len(self.manager.targets("start")), 1)
        self.assertTrue(self.next.is_dir())
        self.assertTrue(self.record_path.is_file())
        self.assertIs(self.trial.current, self.first)
        self.assertIsNone(self.owner.current("lab").evidence)
        self.assertEqual(fixtures.fingerprint(self.dest), self.original)
        before = [fixtures.fingerprint(p) for p in (self.home, self.scratch, self.next)]
        self.child("recover", valid=False)
        self.independent(1, self.dest, valid=False)
        self.independent(2, self.next, valid=False)
        self.child("read", valid=False)
        self.assertEqual(before, [fixtures.fingerprint(p) for p in (self.home, self.scratch, self.next)])

    def test_pool_populated_at_release_invalidates_even_unchanged_copy(self):
        self.begin()
        self.note.write_text("before")

        def refill(action, names):
            if action == "release":
                self.write(self.candidate())
            return True

        self.manager.after = refill
        with self.assertRaises(pause.PauseError):
            self.trial.rehearse_catchup(self.first, self.next)
        self.assertFalse(self.manager.held())
        self.assertEqual(self.manager.running(), services.ACTIVE)
        self.assertTrue(self.record_path.is_file())
        self.assertFalse(self.next.exists())
        self.assertEqual(fixtures.fingerprint(self.dest), self.original)
        self.independent(1, self.dest, valid=False)
        self.independent(2, self.dest, valid=False)

    def test_interrupted_restart_recovers_in_another_process_without_confirming_copy(self):
        self.begin()
        self.manager.after = lambda action, names: action != "start"
        with self.assertRaises(pause.PauseError):
            self.trial.rehearse_catchup(self.first, self.next)
        self.assertEqual(len(self.manager.targets("start")), 1)
        self.assertTrue(self.next.is_dir())
        before = fixtures.fingerprint(self.next)
        self.child("recover", valid=True)
        self.assertFalse(self.record_path.exists())
        self.assertEqual(before, fixtures.fingerprint(self.next))
        self.independent(1, self.dest, valid=False)
        self.independent(2, self.next, valid=False)

    def test_loss_of_pause_record_blocks_recovery_despite_published_copy(self):
        self.begin()
        self.manager.after = lambda action, names: action != "start"
        with self.assertRaises(pause.PauseError):
            self.trial.rehearse_catchup(self.first, self.next)
        self.assertTrue(self.next.is_dir())
        self.record_path.unlink()
        self.child("recover", valid=False)
        self.assertFalse(self.record_path.exists())
        self.independent(2, self.next, valid=False)

    def test_lost_external_witness_at_release_cannot_be_rebuilt_from_the_copy(self):
        self.begin()

        def forget(action, names):
            if action == "release":
                self.owner.write("DELETE FROM grants")
            return True

        self.manager.after = forget
        with self.assertRaises(restore.RestoreError):
            self.trial.rehearse_catchup(self.first, self.next)
        self.assertTrue(self.next.is_dir())
        self.assertFalse(self.record_path.exists())
        self.assertIsNone(self.owner.current("lab"))
        self.independent(1, self.dest, valid=False)
        self.independent(2, self.next, valid=False)

    def test_spare_reader_cannot_revalidate_matching_restore_evidence(self):
        self.begin()
        self.trial.rehearse_catchup(self.first, self.next)
        self.independent(2, self.next, valid=True)
        # Simulate the wrong supervisor returning the same bytes in a LabGrant.
        self.owner.write("CREATE TABLE support(dev, ino)")
        info = self.next.parent.stat()
        self.owner.write("INSERT INTO support VALUES (?,?)", info.st_dev, info.st_ino)
        with self.assertRaises(restore.RestoreError):
            proof.reverify_restoration(self.next, account="lab", generation=2,
                                       authority=preservation.Reader(self.control))

    def test_late_spare_edit_invalidates_preservation_without_advancing_restore(self):
        self.begin()
        latest = self.trial.rehearse_catchup(self.first, self.next)
        self.write(self.candidate())
        transfer = restore._transfer

        def edit(*args):
            transfer(*args)
            (self.spare / "uploads/late").write_bytes(b"late")

        with patch.object(restore, "_transfer", edit), self.assertRaises(keep.PreservationError):
            self.save()
        self.assertFalse(self.target.exists())
        self.assertTrue((self.target.parent / ".incomplete").is_dir())
        self.assertIsNone(self.lab.current("lab").evidence)
        self.child("read", valid=False)
        self.assertIs(self.trial.current, latest)
        self.independent(2, self.next, valid=True)
