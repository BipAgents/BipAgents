"""Private offline rehearsal. Only the fabricated installer fixtures are used."""
import os
import shutil
import sqlite3
import stat
import subprocess
import sys
import unittest
from contextlib import closing
from dataclasses import replace
from pathlib import Path
from unittest.mock import patch

import test_migration_inventory as fixtures
import test_migration_profile_files as profiles
from bipinstall import migration_restore as mr


class RestoreTests(unittest.TestCase):
    def setUp(self):
        profiles.ProfileFilesTests.setUp(self)
        self.destination = self.root / "private-restored"
        self.memory = self.profile / "memories/USER.md"

    def prepare(self):
        return mr.prepare_restore(self.home, self.root)

    def restored(self, source):
        return self.destination / source.relative_to(self.home)

    def rejected(self, snap, ref):
        with self.assertRaises(mr.RestoreError) as error:
            mr.restore_profiles(snap, ref, self.destination)
        self.assertNotIn("private-", str(error.exception))
        self.assertFalse(self.destination.exists())
        self.assertEqual(list(self.root.glob(".restore-*")), [])

    def test_wals_both_schemas_and_profile_files_survive_disposal(self):
        fixtures.state(self.hub / "state.db", 33)
        fixtures.state(self.project / "state.db", 34)
        big = self.profile / "uploads/big"
        self.files[big] = os.urandom(2 * 1024 * 1024 + 19)
        big.write_bytes(self.files[big])
        big.chmod(0o400)
        (self.profile / ".env").write_text("private-secret")
        with closing(sqlite3.connect(self.named)) as hub, closing(sqlite3.connect(self.other)) as project, \
                closing(sqlite3.connect(self.bridge)) as bridge:
            for db in hub, project:
                db.execute("UPDATE messages SET content='latest'")
                db.commit()
                db.execute("UPDATE messages SET content='unfinished'")
            bridge.execute("UPDATE threads SET version=42")
            bridge.commit()
            before = fixtures.fingerprint(self.home)
            with self.prepare() as (snap, ref):
                staged = fixtures.fingerprint(snap.root)
                result = mr.restore_profiles(snap, ref, self.destination)
                self.assertEqual(result, snap.inventory)
                self.assertFalse(result.activation_allowed)
                self.assertEqual([s.schema for s in result.sources], [None, 33, 33, 34, 34])
                self.assertNotIn("private-", repr((ref, result)))
                self.assertEqual(staged, fixtures.fingerprint(snap.root))
                for path in snap.root.rglob("*"):
                    self.assertFalse(path.samefile(self.destination / path.relative_to(snap.root)))
            self.assertFalse(snap.root.exists())
            self.assertEqual(before, fixtures.fingerprint(self.home))

        self.home.rename(self.root / "offline")
        restored = fixtures.fingerprint(self.destination)
        self.assertEqual(mr.verify_restoration(self.destination, ref), result)
        self.assertEqual(restored, fixtures.fingerprint(self.destination))
        files = set()
        for path in (self.destination, *self.destination.rglob("*")):
            self.assertEqual(path.stat().st_uid, os.geteuid())
            if path.is_dir():
                self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o700)
            else:
                files.add(path)
                self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o400 if path == self.restored(big) else 0o600)
        expected = set(self.files) | {self.named, self.other, self.bridge, self.hub / "state.db", self.project / "state.db"}
        self.assertEqual(files, {self.restored(path) for path in expected})
        for path, data in self.files.items():
            self.assertEqual(self.restored(path).read_bytes(), data)
        for original in self.named, self.other, self.bridge:
            with closing(sqlite3.connect(self.restored(original).as_uri() + "?immutable=1", uri=True)) as db:
                if original == self.bridge:
                    self.assertEqual(db.execute("SELECT version FROM threads").fetchall(), [(42,), (42,)])
                else:
                    self.assertEqual(db.execute("SELECT content FROM messages").fetchall(), [("latest",)])

    def test_wrong_origin_rejected_before_copy(self):
        for record in ('{"preexisting":true}', '{}'):
            self.record.write_text(record)
            before = fixtures.fingerprint(self.home)
            with patch.object(mr.ms, "snapshot_databases", side_effect=AssertionError):
                with self.assertRaises(mr.RestoreError), self.prepare():
                    self.fail()
            self.assertEqual(before, fixtures.fingerprint(self.home))

    def test_other_snapshot_even_with_identical_inventory_and_db_only_mode(self):
        with self.prepare() as (snap, ref), self.prepare() as (other, _), \
                mr.ms.snapshot_databases(self.home, self.root) as db_only:
            self.assertEqual(snap.inventory, other.inventory)
            self.assertEqual(snap.inventory, db_only.inventory)
            with patch.object(mr, "_transfer", side_effect=AssertionError):
                self.rejected(other, ref)
                self.rejected(db_only, ref)
                self.rejected(replace(snap, inventory=replace(snap.inventory, origin="personal")), ref)
                with self.assertRaises(mr.RestoreError):
                    mr.verify_restoration(snap.root, ref)

    def test_same_bytes_in_replaced_snapshot_directory_are_not_the_pinned_copy(self):
        with self.prepare() as (snap, ref):
            moved = self.root / "moved"
            snap.root.rename(moved)
            shutil.copytree(moved, snap.root)
            with patch.object(mr, "_transfer", side_effect=AssertionError):
                self.rejected(snap, ref)

    def test_restore_with_original_offline_and_no_sqlite_file_connection(self):
        connect = sqlite3.connect

        def memory_only(database, *args, **kwargs):
            self.assertEqual(database, ":memory:")
            return connect(database, *args, **kwargs)

        with self.prepare() as (snap, ref):
            self.home.rename(self.root / "offline")
            with patch.object(sqlite3, "connect", memory_only):
                mr.restore_profiles(snap, ref, self.destination)
        self.assertEqual(mr.verify_restoration(self.destination, ref), ref.inventory)

    def test_corruption_before_first_transfer_including_optional_file(self):
        for change in (lambda p: p.write_bytes(b"x" * p.stat().st_size), lambda p: p.unlink(),
                       lambda p: p.chmod(0o644), lambda p: p.with_name("unexpected").mkdir()):
            with self.prepare() as (snap, ref):
                change(snap.root / self.memory.relative_to(self.home))
                with patch.object(mr, "_transfer", side_effect=AssertionError):
                    self.rejected(snap, ref)

    def test_reference_predates_snapshot_file_handoff(self):
        prepare = mr.ms._prepare

        def damaged(*args):
            snap = prepare(*args)
            (snap.root / self.memory.relative_to(self.home)).write_bytes(b"x" * self.memory.stat().st_size)
            return snap

        with patch.object(mr.ms, "_prepare", damaged):
            with self.assertRaisesRegex(mr.RestoreError, "profile-integrity"), self.prepare():
                self.fail()
        self.assertEqual(list(self.root.iterdir()), [self.home])

    def test_detect_damage_on_destination_even_if_counts_match(self):
        transfer = mr._transfer
        for path, change, reason in (
            (self.memory, lambda p: p.write_bytes(b"x" * p.stat().st_size), "profile-integrity"),
            (self.named, lambda p: fixtures.sql(p, "UPDATE messages SET content='edited'"), "database-integrity"),
            (self.bridge, lambda p: fixtures.sql(p, "UPDATE thread_segments SET session_id='missing'"),
             "session-reference"),
            (self.profile, lambda p: p.chmod(0o755), "directory-mode"),
            (self.other, lambda p: p.chmod(0o640), "file-mode"),
        ):
            def damage(source, stage, entries):
                transfer(source, stage, entries)
                change(stage / path.relative_to(self.home))

            with self.subTest(reason=reason), self.prepare() as (snap, ref), patch.object(mr, "_transfer", damage):
                with self.assertRaisesRegex(mr.RestoreError, reason):
                    mr.restore_profiles(snap, ref, self.destination)
                self.assertFalse(self.destination.exists())
                self.assertEqual(list(self.root.glob(".restore-*")), [])

    def test_reverify_rejects_missing_extra_links_special_and_modes(self):
        with self.prepare() as (snap, ref):
            mr.restore_profiles(snap, ref, self.destination)
        path = self.restored(self.memory)
        extra = path.with_name("extra")
        for create in (lambda: extra.touch(), lambda: extra.mkdir(), lambda: extra.symlink_to(self.cfg),
                       lambda: os.link(path, extra), lambda: os.mkfifo(extra)):
            create()
            with self.assertRaises(mr.RestoreError):
                mr.verify_restoration(self.destination, ref)
            extra.rmdir() if extra.is_dir() else extra.unlink()
        for target in self.root, self.destination, path.parent, path:
            mode = stat.S_IMODE(target.stat().st_mode)
            target.chmod(mode | 0o040)
            with self.assertRaises(mr.RestoreError):
                mr.verify_restoration(self.destination, ref)
            target.chmod(mode)
        path.unlink()
        with self.assertRaises(mr.RestoreError):
            mr.verify_restoration(self.destination, ref)

    def test_late_change_to_snapshot_blocks_publication(self):
        transfer = mr._transfer

        def change(source, stage, entries):
            transfer(source, stage, entries)
            (source.home / self.memory.relative_to(self.home)).write_bytes(b"edited")

        with self.prepare() as (snap, ref), patch.object(mr, "_transfer", change):
            self.rejected(snap, ref)

    def test_interrupted_write_cleans_up_and_retries(self):
        def interrupt(stream, out, **kwargs):
            out.write(stream.read(7))
            raise OSError("private-error")

        before = fixtures.fingerprint(self.home)
        with self.prepare() as (snap, ref):
            staged = fixtures.fingerprint(snap.root)
            with patch.object(mr.shutil, "copyfileobj", interrupt):
                self.rejected(snap, ref)
            self.assertEqual(staged, fixtures.fingerprint(snap.root))
            mr.restore_profiles(snap, ref, self.destination)
        self.assertEqual(before, fixtures.fingerprint(self.home))
        self.assertEqual(mr.verify_restoration(self.destination, ref), ref.inventory)

    def test_abrupt_exit_leaves_no_target_and_retry_ignores_orphans(self):
        before = fixtures.fingerprint(self.home)
        child = subprocess.run([sys.executable, "-B", "-W", "error", "-c", """
import os, sys
from pathlib import Path
from bipinstall import migration_restore as mr
home, scratch, destination = map(Path, sys.argv[1:])
def stop(stream, out, **kwargs):
    out.write(stream.read(7))
    out.flush()
    os._exit(73)
mr.shutil.copyfileobj = stop
with mr.prepare_restore(home, scratch) as (snap, ref):
    mr.restore_profiles(snap, ref, destination)
""", str(self.home), str(self.root), str(self.destination)], cwd=Path(__file__).resolve().parents[1], timeout=10)
        self.assertEqual(child.returncode, 73)
        self.assertFalse(self.destination.exists())
        orphan, = self.root.glob(".restore-*")
        self.assertEqual(stat.S_IMODE(orphan.stat().st_mode), 0o700)
        partial = fixtures.fingerprint(orphan)
        self.assertTrue(any(p.is_file() and p.stat().st_size == 7 for p in orphan.rglob("*")))
        with self.prepare() as (snap, ref):
            mr.restore_profiles(snap, ref, self.destination)
        self.assertEqual(before, fixtures.fingerprint(self.home))
        self.assertEqual(partial, fixtures.fingerprint(orphan))
        self.assertEqual(mr.verify_restoration(self.destination, ref), ref.inventory)

    def test_private_parent_outside_both_inputs_and_no_symlink(self):
        public = self.root / "public"
        public.mkdir()
        public.chmod(0o755)
        alias = self.root / "alias"
        alias.symlink_to(self.root)
        self.profile.chmod(0o700)
        with self.prepare() as (snap, ref):
            for parent in public, alias, self.profile, snap.root, self.root / "absent":
                before = fixtures.fingerprint(self.root)
                with self.assertRaises(mr.RestoreError):
                    mr.restore_profiles(snap, ref, parent / "new")
                self.assertEqual(before, fixtures.fingerprint(self.root))

    def test_existing_targets_never_replaced_or_removed(self):
        with self.prepare() as (snap, ref):
            for create in (lambda: self.destination.mkdir(), lambda: self.destination.write_bytes(b"keep"),
                           lambda: self.destination.symlink_to(self.root / "absent"),
                           lambda: self.destination.symlink_to(self.home)):
                create()
                before = fixtures.fingerprint(self.root)
                with self.assertRaises(mr.RestoreError):
                    mr.restore_profiles(snap, ref, self.destination)
                self.assertEqual(before, fixtures.fingerprint(self.root))
                if self.destination.is_symlink() or self.destination.is_file():
                    self.destination.unlink()
                else:
                    self.destination.rmdir()
            mr.restore_profiles(snap, ref, self.destination)
            before = fixtures.fingerprint(self.destination)
            with self.assertRaises(mr.RestoreError):
                mr.restore_profiles(snap, ref, self.destination)
            self.assertEqual(before, fixtures.fingerprint(self.destination))

    def test_late_substitution_after_cold_read_blocks_publication(self):
        publish = mr._publish

        def race(parent_fd, holder, staged, name):
            staged.home.rename(holder.home / "moved")
            staged.home.mkdir(mode=0o700)
            publish(parent_fd, holder, staged, name)

        with self.prepare() as (snap, ref), patch.object(mr, "_publish", race):
            self.rejected(snap, ref)

    def test_unsupported_exclusive_rename_never_publishes(self):
        before = fixtures.fingerprint(self.home)
        with self.prepare() as (snap, ref), patch.object(mr.ctypes, "CDLL") as libc:
            libc.return_value.renameat2.return_value = -1
            libc.return_value.renameatx_np.return_value = -1
            with self.assertRaisesRegex(mr.RestoreError, "^exclusive-rename$"):
                mr.restore_profiles(snap, ref, self.destination)
        self.assertFalse(self.destination.exists())
        self.assertEqual(list(self.root.glob(".restore-*")), [])
        self.assertEqual(before, fixtures.fingerprint(self.home))

    def test_empty_destination_created_at_publication_wins(self):
        publish = mr._publish

        def race(*args):
            self.destination.mkdir()
            publish(*args)

        with self.prepare() as (snap, ref), patch.object(mr, "_publish", race):
            with self.assertRaisesRegex(mr.RestoreError, "exclusive-rename"):
                mr.restore_profiles(snap, ref, self.destination)
        self.assertEqual(list(self.destination.iterdir()), [])
        self.assertEqual(list(self.root.glob(".restore-*")), [])
