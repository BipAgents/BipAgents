"""One simulated stop, two external authorities and two synthetic Hermes schemas."""
import json
import os
import signal
import subprocess
import sys
import unittest
from dataclasses import asdict, replace
from pathlib import Path
from unittest.mock import patch

import test_migration_catchup_spares as combined
import test_migration_inventory as fixtures
import test_migration_pause as services
import test_migration_restore_evidence as external
import test_migration_spare_preservation as preservation
import test_migration_spares as pool
from bipinstall import migration_inventory as inv
from bipinstall import migration_paired_preservation as paired
from bipinstall import migration_pause as pause
from bipinstall import migration_restore as restore
from bipinstall import migration_restore_evidence as proof
from bipinstall import migration_spare_preservation as keep
from bipinstall import migration_spares as spares


def pair(root, owner, lab):
    return paired.Pair("lab", 2, root / "declared/copy", root / "support/copy", owner, lab)


def worker(root, operation):
    home, scratch = root / "private-home", root / "protected"
    if operation == "read":
        trial = pair(root, external.Reader(root / "control"), preservation.Reader(root / "reserve-control"))
        try:
            assert not trial.reverify().activation_allowed
        except keep.PreservationError:
            sys.exit(41)
        return
    manager = services.Manager(home)
    state = root / "manager.json"
    if operation == "recover":
        saved = json.loads(state.read_text())
        manager.revision = saved["revision"]
        manager.units = {k: pause.Unit(**v) for k, v in saved["units"].items()}
        remaining = services.ACTIVE - manager.running()
        try:
            paired.recover_pause(home, scratch, manager)
        except pause.PauseError:
            assert not manager.calls
            sys.exit(41)
        assert not manager.held() and manager.running() == services.ACTIVE
        assert sorted(manager.targets("start")) == sorted(remaining)
        assert not manager.targets("stop")
        return

    def cut():
        state.write_text(json.dumps(asdict(manager.observe()), default=str))
        os.kill(os.getpid(), signal.SIGKILL)

    def after(action, names):
        if operation == action:
            cut()
        return True

    manager.after = after
    publish = restore._publish

    def interrupt(*args):
        publish(*args)
        if operation == "between":
            assert manager.held() and not manager.running()
            cut()

    class Issuer(preservation.Manager):
        def complete(self, *args):
            if operation == "one":
                cut()
            result = super().complete(*args)
            if operation == "both":
                cut()
            return result

    with patch.object(restore, "_publish", interrupt):
        pair(root, external.Manager(root / "control"), Issuer(root / "reserve-control")).preserve(
            home, scratch, manager)
    raise AssertionError("missed interruption")


class PairTests(unittest.TestCase):
    candidate = combined.CombinedTests.candidate
    row = combined.CombinedTests.row
    write = combined.CombinedTests.write

    def setUp(self):
        combined.CombinedTests.setUp(self)
        self.pair = pair(self.root, self.owner, self.lab)
        self.dest = self.pair.profiles
        self.dest.parent.mkdir(mode=0o700)
        self.owner.write("UPDATE grants SET generation=2, destination=?", str(self.dest))
        self.write(self.candidate())

    def child(self, operation, code=0):
        proc = subprocess.run([sys.executable, "-IB", "-W", "error", "-c",
                               "import sys; sys.path[:0]=['.', 'tests']; from pathlib import Path; "
                               "from test_migration_paired_preservation import worker; "
                               "worker(Path(sys.argv[1]), sys.argv[2])", str(self.root), operation],
                              cwd=Path(__file__).resolve().parents[1], capture_output=True, timeout=15)
        self.assertEqual(proc.returncode, code)
        self.assertFalse(proc.stdout or proc.stderr)

    def save(self):
        return self.pair.preserve(self.home, self.scratch, self.manager)

    def refused(self):
        with self.assertRaises(keep.PreservationError) as error:
            self.save()
        self.assertNotIn(str(self.root), str(error.exception))
        self.child("read", 41)

    def pending(self):
        for authority in (self.owner, self.lab):
            grant = authority.current("lab")
            self.assertIsNone(grant.evidence)
            self.assertIsNone(grant.digest)

    def blocked(self):
        self.refused()
        self.assertFalse(self.manager.calls)
        self.assertFalse(self.dest.exists() or self.target.exists())

    def success(self, schema):
        self.candidate("notlisted")
        history = self.spare / "state.db"
        fixtures.state(history, schema, pool.ONE)
        fixtures.sql(history, "UPDATE sessions SET hidden=1, archived=1")
        (self.spare / "uploads/nested/empty").mkdir(parents=True)
        self.note.write_text("last version")
        before = fixtures.fingerprint(self.home)
        transfer = restore._transfer
        observed = []

        def check(source, stage, entries):
            self.assertTrue(self.manager.held())
            self.assertFalse(self.manager.running())
            self.pending()
            observed.append((self.manager.revision, self.manager.units[services.HUB].barrier))
            transfer(source, stage, entries)

        with patch.object(restore, "_transfer", check):
            self.assertFalse(self.save().activation_allowed)
        self.assertEqual(len(observed), 2)
        self.assertEqual(observed[0], observed[1])
        self.assertCountEqual(self.manager.targets("stop"), services.ACTIVE)
        self.assertCountEqual(self.manager.targets("start"), services.ACTIVE)
        self.assertEqual([a for a, _ in self.manager.calls if a in ("hold", "release")], ["hold", "release"])
        self.assertFalse(self.record_path.exists())
        self.assertEqual(before, fixtures.fingerprint(self.home))
        for path in (self.named, self.bridge, self.note, self.upload, self.other):
            self.assertEqual((self.dest / path.relative_to(self.home)).read_bytes(), path.read_bytes())
        for path in (self.pool, history, self.spare / ".env", self.profile.parent / "notlisted/SOUL.md"):
            self.assertEqual((self.target / path.relative_to(self.home)).read_bytes(), path.read_bytes())
            self.assertFalse((self.dest / path.relative_to(self.home)).exists())
        self.assertTrue((self.target / self.spare.relative_to(self.home) / "uploads/nested/empty").is_dir())
        self.assertFalse((self.target / self.profile.relative_to(self.home)).exists())
        for dest in (self.dest, self.target):
            self.assertFalse((dest / self.cfg.relative_to(self.home)).exists())
            for path in dest.rglob("*"):
                self.assertFalse(path.stat().st_mode & 0o077)
        self.assertIsNone(inv.inventory(self.home).sources)
        self.assertEqual(spares.classify_spares(self.home).issue, "unlisted-profile")
        with self.assertRaises(restore.RestoreError):
            with restore.prepare_restore(self.home, self.scratch):
                self.fail("unexpected ordinary restoration")
        with self.assertRaises(restore.RestoreError):
            proof.reverify_restoration(self.dest, account="lab", generation=2, authority=self.owner)
        with self.assertRaises(keep.PreservationError):
            keep.reverify_spares(self.target, account="lab", generation=2, authority=self.lab)
        self.home.rename(self.root / "offline")
        before = fixtures.fingerprint(self.root)
        self.child("read")
        self.assertEqual(before, fixtures.fingerprint(self.root))
        self.owner.write("DELETE FROM grants")
        self.child("read", 41)

    def test_one_hold_and_negative_migration_schema_33(self):
        self.success(33)

    def test_one_hold_and_negative_migration_schema_34(self):
        self.success(34)

    def test_unlisted_only_and_lost_spare_authority(self):
        self.pool.unlink()
        self.assertFalse(self.save().activation_allowed)
        self.assertIsNone(inv.inventory(self.home).sources)
        self.child("read")
        self.lab.write("DELETE FROM grants")
        self.child("read", 41)

    def test_wrong_role_source_generation_or_attestation_before_stop(self):
        for issuer, grant in ((self.owner, keep.LabGrant(**vars(self.owner.current("lab")), parent_id=(1, 2),
                                                       synthetic_frozen=True, protected_storage=True)),
                              (self.lab, external.Reader(self.lab.path).current("lab")),
                              (self.lab, replace(self.lab.current("lab"), synthetic_frozen=False)),
                              (self.lab, replace(self.lab.current("lab"), protected_storage=False)),
                              (self.lab, replace(self.lab.current("lab"), generation=3)),
                              (self.owner, replace(self.owner.current("lab"), home_id=(1, 2)))):
            with patch.object(issuer, "current", return_value=grant):
                self.blocked()

    def test_invalid_pool_personal_and_unfinished_refused_before_stop(self):
        self.record.write_text('{"preexisting":true}')
        self.blocked()
        self.record.unlink()
        self.write(self.row() | {"sandboxed": True})
        self.blocked()
        self.write(self.row())
        (self.spare / ".bipagents-making").touch()
        self.blocked()

    def test_incomplete_view_prevents_hold(self):
        with patch.object(self.manager, "observe", return_value=replace(self.manager.observe(), complete=False)):
            self.blocked()

    def test_incomplete_stop_never_copies(self):
        self.manager.after = lambda action, names: action != "stop"
        self.refused()
        self.assertTrue(self.manager.held() and self.manager.running())
        self.assertFalse(self.dest.exists() or self.target.exists())
        self.pending()
        self.manager.after = lambda *args: True
        paired.recover_pause(self.home, self.scratch, self.manager)
        self.assertEqual(self.manager.running(), services.ACTIVE)

    def race(self, change):
        publish = restore._publish

        def between(*args):
            publish(*args)
            change()

        with patch.object(restore, "_publish", between):
            self.refused()
        self.assertTrue(self.manager.held() and self.dest.exists())
        self.assertFalse(self.target.exists())
        self.assertFalse(self.manager.targets("start"))
        self.pending()

    def test_declared_edit_between_copies(self):
        self.race(lambda: self.note.write_text("after!"))

    def test_reserve_edit_between_copies(self):
        self.race(lambda: (self.spare / "SOUL.md").write_text("after!"))

    def test_unobserved_restart_between_copies(self):
        self.race(lambda: setattr(self.manager, "revision", self.manager.revision + 2))

    def test_changed_authority_at_release(self):
        def lose(action, names):
            if action == "release":
                self.lab.write("DELETE FROM grants")
            return True

        self.manager.after = lose
        self.refused()
        self.assertFalse(self.record_path.exists())
        self.assertTrue(self.dest.exists() and self.target.exists())
        self.assertIsNone(self.owner.current("lab").evidence)

    def test_identical_replacement_at_restart_cannot_inherit_seal(self):
        def change(action, names):
            if action == "release":
                path = self.dest / self.note.relative_to(self.home)
                path.rename(self.root / "old")
                path.write_bytes((self.root / "old").read_bytes())
                path.chmod(0o600)
            return True

        self.manager.after = change
        self.refused()
        self.pending()

    def test_cold_edit_of_reserve_then_stale_generation(self):
        self.save()
        self.child("read")
        with self.assertRaises(keep.PreservationError):
            replace(self.pair, generation=3).reverify()
        (self.target / self.spare.relative_to(self.home) / ".env").write_text("changed")
        self.child("read", 41)

    def test_crossed_confirmations_from_two_holds(self):
        self.save()
        self.child("read")
        first = self.owner.current("lab")
        for authority in (self.owner, self.lab):
            authority.write("UPDATE grants SET evidence=NULL,digest=NULL")
        self.dest.rename(self.root / "old")
        self.target.rename(self.root / "old-spares")
        self.save()
        self.child("read")
        self.dest.rename(self.root / "new")
        (self.root / "old").rename(self.dest)
        self.owner.write("UPDATE grants SET evidence=?,digest=?", first.evidence, first.digest)
        self.child("read", 41)

    def interrupted(self, operation):
        self.child(operation, -signal.SIGKILL)
        self.assertTrue(self.dest.exists() and self.record_path.exists())
        self.assertEqual(self.target.exists(), operation != "between")
        self.pending()
        self.child("read", 41)
        before = fixtures.fingerprint(self.dest)
        self.child("recover")
        self.assertFalse(self.record_path.exists())
        self.pending()
        self.refused()
        self.assertEqual(before, fixtures.fingerprint(self.dest))
        self.assertFalse(self.manager.calls)

    def test_death_between_publications(self):
        self.interrupted("between")

    def test_death_during_restart(self):
        self.interrupted("start")

    def test_death_at_release_cannot_replay_or_confirm(self):
        self.child("release", -signal.SIGKILL)
        self.assertTrue(self.record_path.exists())
        self.assertTrue(self.dest.exists() and self.target.exists())
        self.child("recover", 41)
        self.child("read", 41)
        self.pending()

    def test_later_writes_do_not_advance_the_attested_pause(self):
        def advance(action, names):
            if action == "release":
                self.note.write_text("later")
                (self.spare / ".env").write_text("later")
            return True

        self.manager.after = advance
        self.save()
        self.child("read")
        self.assertEqual((self.dest / self.note.relative_to(self.home)).read_text(), "before")
        secret = self.target / self.spare.relative_to(self.home) / ".env"
        self.assertEqual(secret.read_text(), "private-opaque")

    def test_changed_scope_blocks_recovery(self):
        self.child("start", -signal.SIGKILL)
        self.pool.unlink()
        self.child("recover", 41)
        self.assertTrue(self.record_path.exists())
        self.child("read", 41)

    def test_death_between_confirmations(self):
        self.child("one", -signal.SIGKILL)
        self.assertFalse(self.record_path.exists())
        self.assertIsNotNone(self.owner.current("lab").evidence)
        self.assertIsNone(self.lab.current("lab").evidence)
        self.child("read", 41)
        self.refused()
        self.assertIsNone(self.lab.current("lab").evidence)

    def test_death_after_both_confirmations(self):
        self.child("both", -signal.SIGKILL)
        self.home.rename(self.root / "offline")
        self.child("read")

    def test_journal_on_either_side_refuses_both_transfers(self):
        for db in (self.named, self.spare / "state.db"):
            wal = db.with_name("state.db-wal")
            wal.touch()
            with patch.object(restore, "_transfer") as transfer:
                self.refused()
                transfer.assert_not_called()
            self.pending()
            self.assertTrue(self.manager.held())
            paired.recover_pause(self.home, self.scratch, self.manager)
            wal.unlink()

    def test_declared_store_never_accepts_an_ambiguous_owner_on_either_schema(self):
        for db in (self.named, self.other):
            fixtures.sql(db, f"UPDATE sessions SET profile_name='{pool.ONE}'")
            self.refused()
            self.assertFalse(self.dest.exists() or self.target.exists())
            self.pending()
            paired.recover_pause(self.home, self.scratch, self.manager)
            fixtures.sql(db, "UPDATE sessions SET profile_name=NULL")

    def test_missing_journal_blocks_recovery(self):
        self.child("between", -signal.SIGKILL)
        self.record_path.unlink()
        self.child("recover", 41)
        self.child("read", 41)
        self.pending()

    def test_edit_after_first_confirmation_blocks_second(self):
        complete = self.owner.complete

        def change(*args):
            result = complete(*args)
            (self.dest / self.note.relative_to(self.home)).write_text("tamper")
            return result

        with patch.object(self.owner, "complete", change):
            self.refused()
        self.assertIsNone(self.lab.current("lab").evidence)

    def test_lost_authority_between_copies(self):
        publish = restore._publish

        def revoke(*args):
            publish(*args)
            self.owner.write("UPDATE grants SET allowed=0")

        with patch.object(restore, "_publish", revoke):
            self.refused()
        self.assertTrue(self.manager.held() and self.dest.exists())
        self.assertFalse(self.target.exists())
        self.assertIsNone(self.lab.current("lab").evidence)

    def test_read_only_witness_cannot_begin_or_repair(self):
        self.pair = replace(self.pair, owner=external.Reader(self.control))
        self.blocked()

    def test_self_hosted_unlisted_take_is_preserved_and_still_blocks_inventory(self):
        self.cfg.write_text(self.cfg.read_text().removeprefix("cloud = true\n"))
        self.pool.unlink()
        self.assertFalse(self.save().activation_allowed)
        self.child("read")
        self.assertIsNone(inv.inventory(self.home).sources)


class IndependentTests(unittest.TestCase):
    candidate = combined.CombinedTests.candidate
    row = combined.CombinedTests.row
    write = combined.CombinedTests.write
    setUp = combined.CombinedTests.setUp
    begin = combined.CombinedTests.begin
    save = combined.CombinedTests.save

    def reject(self, schema):
        self.begin()
        self.trial.rehearse_catchup(self.first, self.next)
        self.note.write_text("changed after restart")
        self.write(self.candidate())
        fixtures.state(self.spare / "state.db", schema, pool.ONE)
        self.save()
        self.assertEqual((self.next / self.note.relative_to(self.home)).read_text(), "late")
        self.assertEqual(self.owner.current("lab").home_id, self.lab.current("lab").home_id)
        proof.reverify_restoration(self.next, account="lab", generation=2, authority=self.owner)
        keep.reverify_spares(self.target, account="lab", generation=2, authority=self.lab)
        trial = paired.Pair("lab", 2, self.next, self.target, self.owner, self.lab)
        with self.assertRaisesRegex(keep.PreservationError, "^unconfirmed$"):
            trial.reverify()

    def test_two_valid_independent_receipts_refused_schema_33(self):
        self.reject(33)

    def test_two_valid_independent_receipts_refused_schema_34(self):
        self.reject(34)
