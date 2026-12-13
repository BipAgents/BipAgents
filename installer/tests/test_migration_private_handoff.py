"""One real final snapshot under the simulated manager, independent SQLite witness."""
import hashlib
import sqlite3
import unittest
from contextlib import closing
from dataclasses import replace
from unittest.mock import patch

import test_migration_private_supports as supports
import test_migration_pause as services
from bipinstall import migration_handoff as handoff
from bipinstall import migration_private_supports as private
from bipinstall import space


class PrivateHandoff(unittest.TestCase):
    setUp = supports.PrivateTests.setUp
    start = supports.PrivateTests.start
    refused = supports.PrivateTests.refused
    candidate = supports.PrivateTests.candidate
    row = supports.PrivateTests.row
    write = supports.PrivateTests.write

    def denied(self, session, plan):
        seen = []
        self.refused(session.rehearse, plan, lambda: seen.append(True))
        self.assertFalse(seen)

    def test_tracked_snapshot_and_one_uninterrupted_observation(self):
        session = self.start()
        p2 = self.lab.approve(2)
        self.assertFalse(session.catchup(p2).activation_allowed)
        self.assertFalse(p2.profiles.exists())  # g2 still uses g1
        self.manager.calls.clear()
        plan = self.lab.approve(3)
        seen = []

        def observe():
            self.assertTrue(self.manager.held())
            self.assertFalse(self.manager.running())
            self.assertFalse((self.home / space.SPACE).exists())
            self.assertEqual(self.owner.review("lab").head, hashlib.sha256(plan.ledger.read_bytes()).digest())
            events = self.lab.events()
            self.assertEqual([e[1] for e in events if e[0] == 3], ["pending", "paused", "allocated"])
            self.assertEqual(events[-1][2][0], str(plan.scratch / ".snapshot"))
            self.assertEqual((plan.scratch / ".snapshot" / self.note.relative_to(self.home)).read_text(), "before")
            self.refused(self.route.reverify, p2)
            seen.append(True)
            return True

        with patch.object(handoff, "rehearse", wraps=handoff.rehearse) as common:
            self.assertIsNone(session.rehearse(plan, observe))
            common.assert_called_once()
        self.assertEqual(seen, [True])
        self.assertEqual(len(self.manager.targets("hold")), 1)
        self.assertEqual(len(self.manager.targets("release")), 1)
        services.PauseTests.assert_restored(self)
        self.assertFalse(plan.profiles.exists())
        self.assertEqual(self.lab.events()[-1][:2], [3, "finished"])
        self.refused(self.route.reverify, plan)
        self.refused(self.route.reverify, p2)
        self.denied(session, plan)

    def test_same_size_write_at_release_then_fresh_enrollment(self):
        def late(action, names):
            if action == "release":
                self.note.write_text("latest")
            return True

        self.manager.after = late
        session = self.start()
        self.manager.after = lambda *_: True
        self.assertFalse(self.route.reverify(self.first).activation_allowed)
        self.denied(session, self.lab.approve(2))
        services.PauseTests.assert_restored(self)
        self.assertEqual(self.lab.events()[-1][:2], [2, "finished"])
        p3 = self.lab.approve(3)
        self.route.capture(p3, self.manager)
        note = self.note.relative_to(self.home)
        self.assertEqual((self.first.profiles / note).read_text(), "before")
        self.assertEqual((p3.profiles / note).read_text(), "latest")

    def test_committed_wal_with_writer_still_open(self):
        session = self.start()
        with closing(sqlite3.connect(self.named)) as writer:
            writer.execute("PRAGMA journal_mode=WAL")
            writer.execute("UPDATE messages SET content='later'")
            writer.commit()
            self.assertGreater(self.named.with_name("state.db-wal").stat().st_size, 0)
            self.denied(session, self.lab.approve(2))
        services.PauseTests.assert_restored(self)
        self.assertEqual(self.lab.events()[-1][:2], [2, "finished"])

    def test_unapproved_or_replaced_scratch_no_command(self):
        session = self.start()
        plan = self.lab.plan(2)
        self.denied(session, plan)
        self.lab.approve(2)
        plan.scratch.rename(self.root / "old")
        plan.scratch.mkdir(mode=0o700)
        self.denied(session, plan)
        self.assertFalse(self.manager.calls or list(plan.scratch.iterdir()))
        self.assertFalse(self.route.reverify(self.first).activation_allowed)

    def test_revoked_plan_or_copy_before_pause(self):
        session = self.start()
        plan = self.lab.approve(2)
        for g in (2, 1):
            self.owner.write("UPDATE permits SET revoked=(g=?)", g)
            self.denied(session, plan)
        self.assertFalse(self.manager.calls or list(plan.scratch.iterdir()))

    def test_revoked_first_right_after_rollover_blocks_observation_and_catchup(self):
        session = self.start()
        self.note.write_text("second")
        session.catchup(self.lab.approve(2))
        self.manager.calls.clear()
        plan = self.lab.approve(3)
        self.owner.write("UPDATE permits SET revoked=1 WHERE g=1")
        self.denied(session, plan)
        self.refused(session.catchup, plan)
        self.assertFalse(self.manager.calls or list(plan.scratch.iterdir()))

    def test_revoked_current_right_at_last_stop_no_snapshot_or_recovery(self):
        session = self.start()
        plan = self.lab.approve(2)

        def revoke(action, names):
            if action == "stop" and not self.manager.running():
                self.owner.write("UPDATE permits SET revoked=1 WHERE g=1")
            return True

        self.manager.after = revoke
        self.denied(session, plan)
        self.assertTrue(self.manager.held())
        self.assertFalse((plan.scratch / ".snapshot").exists())
        self.manager.calls.clear()
        self.refused(self.route.recover_pause, plan, self.manager)
        self.assertFalse(self.manager.calls)

    def inject(self, change):
        session = self.start()
        self.note.write_text("second")
        session.catchup(self.lab.approve(2))
        plan = self.lab.approve(3)
        original = handoff.catchup._changed
        injected = []

        def compare(previous, fresh):
            result = original(previous, fresh)
            self.assertFalse(result)
            change(plan)
            injected.append(True)
            return result

        with patch.object(handoff.catchup, "_changed", compare):
            self.denied(session, plan)
        self.assertEqual(injected, [True])
        self.assertTrue(self.manager.held())
        self.assertFalse(self.manager.running())

    def test_lost_historical_protection_during_comparison(self):
        self.inject(lambda p: self.owner.write("UPDATE permits SET statement=NULL WHERE g=1"))

    def test_revoked_final_plan_during_comparison(self):
        self.inject(lambda p: self.owner.write("UPDATE permits SET revoked=1 WHERE g=3"))

    def test_ledger_rollback_during_comparison(self):
        self.inject(lambda p: p.ledger.write_bytes(b""))

    def test_previous_copy_modified_during_comparison(self):
        self.inject(lambda p: (self.first.profiles / self.note.relative_to(self.home)).write_text("attack"))

    def test_new_snapshot_modified_during_comparison(self):
        self.inject(lambda p: (p.scratch / ".snapshot" / self.note.relative_to(self.home)).write_text("attack"))

    def test_callback_failure_requires_explicit_private_recovery(self):
        session = self.start()
        plan = self.lab.approve(2)

        def fail():
            raise handoff.restore.RestoreError("catchup-required")

        self.refused(session.rehearse, plan, fail)
        self.assertTrue(self.manager.held())
        self.assertEqual(self.lab.events()[-1][1], "allocated")
        self.route.recover_pause(plan, self.manager)
        services.PauseTests.assert_restored(self)
        self.refused(self.route.reverify, plan)
        self.assertEqual(self.lab.events()[-1][1], "recovered")

    def test_revocation_in_callback_prevents_restart(self):
        session = self.start()
        plan = self.lab.approve(2)
        self.refused(session.rehearse, plan, lambda: self.owner.write("UPDATE permits SET revoked=1 WHERE g=1"))
        self.assertTrue(self.manager.held())
        self.assertFalse(self.manager.targets("start"))

    def test_space_already_started(self):
        session = self.start()
        (self.home / space.SPACE).mkdir()
        self.denied(session, self.lab.approve(2))
        self.assertFalse(self.manager.calls)
        self.assertEqual(self.lab.events()[-1][1], "sealed")

    def test_spare_pool_added_after_capture(self):
        session = self.start()
        self.pool = self.cfg.with_name("spare-agents.json")
        self.write(self.candidate())
        self.denied(session, self.lab.approve(2))
        self.assertFalse(self.manager.calls)
        self.assertTrue(self.pool.is_file())
        self.assertFalse((self.first.profiles / self.profile.parent.relative_to(self.home) / supports.pool.ONE).exists())

    def test_detached_private_grant_never_uses_ordinary_scratch(self):
        session = self.start()
        trial = session._trial
        trial._scratch = self.scratch
        seen = []
        with self.assertRaises(handoff.restore.RestoreError):
            handoff.rehearse(trial, trial.current, lambda: seen.append(True))
        self.assertFalse(seen or self.manager.calls or list(self.scratch.iterdir()))

    def test_recovered_session_still_needs_old_protection_but_has_new_rights(self):
        session = self.start()
        plan = self.lab.approve(2)
        self.refused(session.rehearse, plan, self.fail)
        self.route.recover_pause(plan, self.manager)
        self.owner.write("UPDATE permits SET revoked=1 WHERE g=1")
        p3 = self.lab.approve(3)
        self.route.capture(p3, self.manager)
        self.assertFalse(self.route.reverify(p3).activation_allowed)
        self.owner.write("UPDATE permits SET statement=NULL WHERE g=1")
        self.refused(self.route.reverify, p3)

    def test_noop_reused_copy_still_requires_first_right(self):
        session = self.start()
        session.catchup(self.lab.approve(2))
        self.manager.calls.clear()
        self.owner.write("UPDATE permits SET revoked=1 WHERE g=1")
        self.denied(session, self.lab.approve(3))
        self.assertFalse(self.manager.calls)

    def test_in_memory_grant_must_match_previous_seal(self):
        session = self.start()
        session._owner.grant = replace(session._owner.grant, digest=bytes(32))
        self.denied(session, self.lab.approve(2))
        self.assertFalse(self.manager.calls)
        self.assertEqual(self.lab.events()[-1][1], "sealed")

    def test_new_file_outside_snapshot_in_callback_prevents_restart(self):
        session = self.start()
        plan = self.lab.approve(2)
        self.refused(session.rehearse, plan, lambda: (plan.scratch / "extra").touch())
        self.assertTrue(self.manager.held())
        self.assertFalse(self.manager.targets("start"))

    def test_paired_conservation_never_opens_a_profile_session(self):
        plan = supports.PrivateTests.paired(self)
        result = self.route.preserve(self.lab.approve(1), self.manager)
        self.assertFalse(result.activation_allowed)
        self.assertFalse(hasattr(result, "rehearse"))
        self.manager.calls.clear()
        self.refused(self.route.capture, self.lab.approve(2), self.manager)
        env = (self.profile.parent / supports.pool.ONE / ".env").relative_to(self.home)
        self.assertTrue((plan.reserves / env).is_file())
        self.assertFalse((plan.profiles / env).exists())
        self.assertFalse(self.manager.calls)
        self.assertFalse(self.route.reverify(plan).activation_allowed)
