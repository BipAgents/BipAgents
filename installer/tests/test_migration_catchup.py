"""Synthetic managed homes, local SQLite and a simulated barrier only."""
import shutil
import sqlite3
import unittest
from contextlib import closing
from unittest.mock import patch

import test_migration_inventory as fixtures
import test_migration_pause as services
import test_migration_rehearsal as initial
from bipinstall import migration_catchup as catchup
from bipinstall import migration_pause as pause
from bipinstall import migration_restore as restore
from bipinstall import migration_snapshot as snap


class CatchupTests(unittest.TestCase):
    def setUp(self):
        initial.RehearsalTests.setUp(self)
        self.next = self.root / "second"
        self.settings = self.other.parent / "config.yaml"

    def begin(self, *, cloud=False):
        if cloud:
            self.cfg.write_text("cloud = true\n" + self.cfg.read_text())
            self.cfg.with_name("setup.json").write_text("{}")
        self.trial = catchup.Rehearsal(self.home, self.scratch, self.manager, self.dest)
        self.first = self.trial.current
        self.original = fixtures.fingerprint(self.dest)
        self.assertFalse(self.first.reference.inventory.activation_allowed)
        self.manager.calls.clear()

    def check(self, destination=None):
        return self.trial.rehearse_catchup(self.trial.current, destination or self.next)

    def resumed_once(self):
        initial.RehearsalTests.resumed(self)
        self.assertEqual(self.manager.targets("start"), self.manager.targets("stop")[::-1])
        self.assertEqual(fixtures.fingerprint(self.dest), self.original)

    def paused(self):
        self.assertTrue(self.manager.held())
        self.assertFalse(self.manager.running())
        self.assertTrue(self.record_path.exists())
        self.assertIs(self.trial.current, self.first)

    def query(self, root, path, query):
        uri = (root / path.relative_to(self.home)).as_uri() + "?immutable=1"
        with closing(sqlite3.connect(uri, uri=True)) as db:
            return db.execute(query).fetchall()

    def changed(self):
        before = fixtures.fingerprint(self.home)
        result = self.check()
        self.assertIs(self.trial.current, result)
        self.assertEqual(result.destination, self.next)
        self.assertFalse(restore.verify_restoration(self.next, result.reference).activation_allowed)
        self.assertEqual(before, fixtures.fingerprint(self.home))
        self.resumed_once()
        return result

    def test_unchanged_takes_one_fresh_snapshot_without_restoring(self):
        self.begin()
        before = fixtures.fingerprint(self.home)
        verify = restore.verify_restoration

        def guarded(*args):
            self.paused()
            return verify(*args)

        with patch.object(restore, "restore_profiles", side_effect=AssertionError), \
                patch.object(restore, "verify_restoration", side_effect=guarded) as read, \
                patch.object(snap, "snapshot_databases", wraps=snap.snapshot_databases) as capture:
            result = self.check()
        self.assertEqual(capture.call_count, 1)
        self.assertTrue(read.called)
        self.assertIs(result.reference, self.first.reference)
        self.assertFalse(self.next.exists())
        self.assertEqual(before, fixtures.fingerprint(self.home))
        self.resumed_once()
        self.manager.calls.clear()
        with self.assertRaisesRegex(restore.RestoreError, "stale-attempt"):
            self.trial.rehearse_catchup(self.first, self.next)
        self.assertFalse(self.manager.calls)

    def test_home_same_counts_main_database_changed_during_initial_transfer(self):
        real = restore.restore_profiles

        def advance(*args):
            self.assertFalse(self.manager.held())
            fixtures.sql(self.named, "UPDATE messages SET content='after-freeze'")
            return real(*args)

        with patch.object(restore, "restore_profiles", advance):
            self.begin()
        self.assertFalse(self.named.with_name("state.db-wal").exists())
        result = self.changed()
        old, new = self.first.reference.inventory.sources[1], result.reference.inventory.sources[1]
        self.assertEqual((old.size, old.counts), (new.size, new.counts))
        self.assertNotEqual(old.sha256, new.sha256)
        query = "SELECT content FROM messages"
        self.assertEqual(self.query(self.dest, self.named, query), [("private-body",)])
        self.assertEqual(self.query(self.next, self.named, query), [("after-freeze",)])

    def test_offer_only_wal_advanced_then_checkpoint_needs_no_transfer(self):
        self.begin(cloud=True)
        main = self.bridge.read_bytes()
        with closing(sqlite3.connect(self.bridge)) as db:
            db.execute("UPDATE threads SET version=29")
            db.commit()
            self.assertEqual(self.bridge.read_bytes(), main)
            self.assertGreater(self.bridge.with_name("bridge.db-wal").stat().st_size, 32)
            self.changed()
            self.assertEqual(self.query(self.next, self.bridge, "SELECT version FROM threads"), [(29,), (29,)])
        self.manager.calls.clear()
        with patch.object(restore, "restore_profiles", side_effect=AssertionError):
            self.assertEqual(self.check(self.root / "unused").destination, self.next)
        self.resumed_once()

    def test_late_attachment_only(self):
        self.begin()
        late = self.upload.with_name("late")
        late.write_bytes(b"new")
        late.chmod(0o400)
        self.changed()
        path = late.relative_to(self.home)
        self.assertFalse((self.dest / path).exists())
        self.assertEqual((self.next / path).read_bytes(), b"new")
        self.assertEqual((self.next / path).stat().st_mode & 0o777, 0o400)

    def test_deleted_memory_stays_deleted(self):
        self.begin(cloud=True)
        self.note.unlink()
        self.changed()
        self.assertFalse((self.next / self.note.relative_to(self.home)).exists())

    def test_same_size_atomic_settings_change_only(self):
        self.begin()
        temp = self.settings.with_suffix(".tmp")
        temp.write_bytes(b"x" * self.settings.stat().st_size)
        temp.replace(self.settings)
        self.changed()
        self.assertEqual((self.next / self.settings.relative_to(self.home)).read_bytes(), self.settings.read_bytes())

    def test_mode_only(self):
        self.begin()
        self.upload.chmod(0o600)
        self.changed()
        self.assertEqual((self.next / self.upload.relative_to(self.home)).stat().st_mode & 0o777, 0o600)

    def test_transfer_and_independent_readback_inside_hold(self):
        self.begin()
        self.note.unlink()
        publish, read = restore.restore_profiles, restore.verify_restoration
        events = []

        def transfer(snapshot, ref, destination):
            self.paused()
            events.append(snapshot.root)
            return publish(snapshot, ref, destination)

        def verify(path, ref):
            self.paused()
            if path == self.next:
                self.assertFalse(events[0].exists())
                events.append(path)
            return read(path, ref)

        with patch.object(restore, "restore_profiles", transfer), patch.object(restore, "verify_restoration", verify):
            self.check()
        self.assertEqual(events[1:], [self.next])
        self.resumed_once()

    def test_cloned_account_at_same_path_refused_before_stop(self):
        self.begin()
        moved = self.root / "moved"
        self.home.rename(moved)
        shutil.copytree(moved, self.home)
        before = fixtures.fingerprint(self.home)
        with self.assertRaisesRegex(restore.RestoreError, "different-account"):
            self.check()
        self.assertFalse(self.manager.calls)
        self.assertEqual(before, fixtures.fingerprint(self.home))

    def test_changed_managed_origin_or_personal_marker_refused_before_stop(self):
        self.begin()
        self.cfg.write_text("cloud = true\n" + self.cfg.read_text())
        with self.assertRaisesRegex(restore.RestoreError, "different-account"):
            self.check()
        self.record.write_text('{"preexisting":true}')
        with self.assertRaises(restore.RestoreError):
            self.check()
        self.assertFalse(self.manager.calls)

    def test_replaced_store_same_bytes_refused_before_stop(self):
        self.begin()
        saved = self.root / "saved"
        self.other.rename(saved)
        shutil.copyfile(saved, self.other)
        with self.assertRaisesRegex(restore.RestoreError, "different-account"):
            self.check()
        self.assertFalse(self.manager.calls)

    def test_foreign_receipt_never_controls_another_account(self):
        self.begin()
        other = CatchupTests()
        self.addCleanup(other.doCleanups)
        other.setUp()
        other.begin()
        self.assertEqual(other.first.reference.inventory, self.first.reference.inventory)
        with self.assertRaisesRegex(restore.RestoreError, "stale-attempt"):
            other.trial.rehearse_catchup(self.first, other.next)
        self.assertFalse(self.manager.calls or other.manager.calls)

    def test_destination_existing_or_inside_either_tree_refused_before_stop(self):
        self.begin()
        self.note.unlink()
        self.next.mkdir()
        for path in self.dest, self.next, self.home / "nested", self.dest / "nested", self.scratch / "nested":
            with self.subTest(path=path.name), self.assertRaises(restore.RestoreError):
                self.check(path)
        self.assertFalse(self.manager.calls)
        self.assertEqual(fixtures.fingerprint(self.dest), self.original)
        self.assertFalse(list(self.next.iterdir()))

    def test_damaged_first_copy_not_excused_by_new_source_data(self):
        self.begin()
        self.note.unlink()
        (self.dest / self.note.relative_to(self.home)).write_bytes(b"damage")
        with self.assertRaisesRegex(restore.RestoreError, "profile-integrity"):
            self.check()
        self.paused()
        self.assertFalse(self.next.exists())
        services.PauseTests.recover(self)

    def test_unexplained_pending_effect_refused(self):
        self.begin()
        fixtures.sql(self.bridge, """INSERT INTO thread_sends(agent,client_id,thread_id,text,created_at)
                     VALUES('private-agent','one','t-private-agent','unsent','1')""")
        with self.assertRaisesRegex(restore.RestoreError, "pending"):
            self.check()
        self.paused()
        self.assertFalse(self.next.exists())
        services.PauseTests.recover(self)
        self.resumed_once()

    def test_late_source_write_during_final_read_refuses_published_copy(self):
        self.begin()
        self.note.unlink()
        real = restore.verify_restoration

        def race(path, ref):
            result = real(path, ref)
            if path == self.next:
                self.upload.with_name("newer").write_bytes(b"later")
            return result

        with patch.object(restore, "verify_restoration", race), self.assertRaisesRegex(restore.RestoreError, "changed"):
            self.check()
        self.paused()
        orphan = fixtures.fingerprint(self.next)
        services.PauseTests.recover(self)
        retry = self.check(self.root / "retry")
        late = self.upload.with_name("newer")
        self.assertEqual((retry.destination / late.relative_to(self.home)).read_bytes(), b"later")
        self.assertEqual(fixtures.fingerprint(self.next), orphan)

    def test_corrupt_new_target_never_becomes_current(self):
        self.begin()
        self.note.write_text("second")
        real = restore.restore_profiles

        def damage(*args):
            result = real(*args)
            (self.next / self.note.relative_to(self.home)).write_text("wrong!")
            return result

        with patch.object(restore, "restore_profiles", damage), self.assertRaises(restore.RestoreError):
            self.check()
        self.paused()
        services.PauseTests.recover(self)
        self.resumed_once()
        self.assertEqual(self.note.read_text(), "second")

    def test_transient_restart_invalidates_even_a_verified_copy(self):
        self.begin()
        self.note.unlink()
        real = restore.restore_profiles

        def transient(*args):
            result = real(*args)
            self.manager.revision += 2
            return result

        with patch.object(restore, "restore_profiles", transient), self.assertRaises(pause.PauseError):
            self.check()
        self.paused()
        with self.assertRaises(pause.PauseError):
            services.PauseTests.recover(self)
        self.assertFalse(self.manager.targets("start"))

    def test_interrupted_transfer_retries_from_latest_source(self):
        self.begin()
        self.note.write_text("intermediate")
        with patch.object(restore, "_transfer", side_effect=KeyboardInterrupt), self.assertRaises(KeyboardInterrupt):
            self.check()
        self.paused()
        self.assertFalse(self.next.exists())
        self.assertEqual(list(self.scratch.iterdir()), [self.record_path])
        services.PauseTests.recover(self)
        self.resumed_once()
        self.manager.calls.clear()
        self.note.write_text("latest")
        self.changed()
        self.assertEqual((self.next / self.note.relative_to(self.home)).read_text(), "latest")

    def test_interrupted_resume_no_duplicate_starts_or_effects_or_stale_reuse(self):
        self.begin(cloud=True)
        fixtures.sql(self.named, """
            INSERT INTO worker_executions VALUES('run','session-private-agent','cron',1,1,'terminal','digest',1);
            INSERT INTO worker_receipts VALUES('run',1,'digest','{}');
        """)
        fixtures.sql(self.bridge, """
            INSERT INTO outbox(id,agent,text,created_at,sent_at) VALUES('once','private-agent','sent','1','2');
        """)
        self.manager.after = lambda action, names: action != "start"
        with self.assertRaises(pause.PauseError):
            self.check()
        self.assertIs(self.trial.current, self.first)
        self.assertEqual(len(self.manager.running()), 1)
        orphan = fixtures.fingerprint(self.next)
        self.manager.after = lambda *_: True
        services.PauseTests.recover(self)
        self.resumed_once()
        self.manager.calls.clear()
        with self.assertRaises(restore.RestoreError):
            self.check()
        self.assertFalse(self.manager.calls)
        self.note.unlink()
        before = fixtures.fingerprint(self.home)
        retry = self.check(self.root / "third")
        self.resumed_once()
        self.manager.calls.clear()
        with self.assertRaisesRegex(restore.RestoreError, "stale-attempt"):
            self.trial.rehearse_catchup(self.first, self.root / "fourth")
        self.assertFalse(self.manager.calls)
        self.assertEqual(self.check(self.root / "fourth").destination, retry.destination)
        self.assertFalse((self.root / "fourth").exists())
        self.resumed_once()
        self.assertEqual(fixtures.fingerprint(self.next), orphan)
        self.assertEqual(fixtures.fingerprint(self.home), before)
        self.assertFalse((retry.destination / self.note.relative_to(self.home)).exists())
        for root in self.home, self.next, retry.destination:
            self.assertEqual(self.query(root, self.named, "SELECT execution_id,sequence FROM worker_receipts"),
                             [("run", 1)])
            self.assertEqual(self.query(root, self.bridge, "SELECT id,sent_at FROM outbox"), [("once", "2")])

    def test_replaced_first_directory_even_identical_content_is_refused(self):
        self.begin()
        old = self.root / "old"
        self.dest.rename(old)
        shutil.copytree(old, self.dest)
        with self.assertRaisesRegex(restore.RestoreError, "replaced-copy"):
            self.check()
        self.paused()
        self.assertFalse(self.next.exists())
        services.PauseTests.recover(self)

    def test_noop_also_rejects_late_source_change(self):
        self.begin()
        real = restore.verify_restoration

        def edit(*args):
            result = real(*args)
            self.note.write_text("changed after capture")
            return result

        with patch.object(restore, "verify_restoration", edit), self.assertRaisesRegex(restore.RestoreError, "changed"):
            self.check()
        self.paused()
        self.assertFalse(self.next.exists())
        services.PauseTests.recover(self)
        self.resumed_once()

    def test_invalid_wal_never_falls_back_to_first_image(self):
        self.begin()
        self.named.with_name("state.db-wal").write_bytes(b"torn")
        with self.assertRaises(restore.RestoreError):
            self.check()
        self.paused()
        self.assertFalse(self.next.exists())
        services.PauseTests.recover(self)
        self.resumed_once()

    def test_destination_created_during_transfer_is_preserved(self):
        self.begin()
        self.note.unlink()
        real = restore._publish

        def race(*args):
            self.next.mkdir()
            (self.next / "new").write_text("keep")
            return real(*args)

        with patch.object(restore, "_publish", race), self.assertRaises(restore.RestoreError):
            self.check()
        self.paused()
        self.assertEqual((self.next / "new").read_text(), "keep")
        services.PauseTests.recover(self)
        self.resumed_once()
