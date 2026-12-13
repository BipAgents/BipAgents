"""Only frozen synthetic homes and a separate, fabricated authority."""
import os
import signal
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
import test_migration_restore_evidence as external
import test_migration_spares as pool
from bipinstall import migration_inventory as inv
from bipinstall import migration_restore as restore
from bipinstall import migration_spare_preservation as keep
from bipinstall import migration_spares as spares


class Reader(external.Reader):
    def current(self, account):
        grant = super().current(account)
        if grant is not None:
            with closing(sqlite3.connect(self.path.as_uri() + "?mode=ro", uri=True)) as db:
                parent = db.execute("SELECT dev, ino FROM support").fetchone()
            return keep.LabGrant(**vars(grant), parent_id=parent, synthetic_frozen=True,
                                 protected_storage=True)


class Manager(Reader, external.Manager):
    pass


def worker():
    operation, root = sys.argv[1], Path(sys.argv[2])
    control = root / "supervisor" / "control"
    target = root / "support" / "copy"
    if operation == "read":
        try:
            result = keep.reverify_spares(target, account="A", generation=1, authority=Reader(control))
        except keep.PreservationError:
            sys.exit(41)
        assert not result.activation_allowed
        return

    def stop():
        os.kill(os.getpid(), signal.SIGKILL)

    class Writer(Manager):
        def complete(self, *args):
            if operation == "before":
                stop()
            result = super().complete(*args)
            if operation == "after":
                stop()
            return result

    if operation == "partial":
        def cut(source, output, **kwargs):
            output.write(source.read(1))
            output.flush()
            stop()
        restore.shutil.copyfileobj = cut
    result = keep.preserve_spares(root / "private-home", target, account="A", generation=1,
                                  authority=Writer(control))
    assert not result.activation_allowed


class PreservationTests(unittest.TestCase):
    candidate = pool.SpareTests.candidate
    row = pool.SpareTests.row
    write = pool.SpareTests.write

    def setUp(self):
        pool.SpareTests.setUp(self)
        self.home.chmod(0o700)
        self.write(self.candidate())
        self.parent = self.root / "support"
        self.parent.mkdir(mode=0o700)
        self.target = self.parent / "copy"
        self.control = self.root / "supervisor" / "control"
        self.control.parent.mkdir(mode=0o700)
        self.manager = Manager(self.control)
        self.manager.write("CREATE TABLE grants(account TEXT PRIMARY KEY, generation, dev, ino, "
                           "destination, allowed, evidence, digest)")
        self.manager.write("CREATE TABLE support(dev, ino)")
        self.manager.write("INSERT INTO support VALUES (?,?)", *inv._stamp(self.parent.stat())[:2])
        self.manager.enroll("A", self.home, self.target)
        self.reader = Reader(self.control)

    def child(self, operation, expected=0):
        proc = subprocess.run([sys.executable, "-I", "-B", "-W", "error", "-c",
                               "import sys; sys.path[:0]=['.', 'tests']; "
                               "import test_migration_spare_preservation as t; t.worker()",
                               operation, str(self.root)], cwd=Path(__file__).resolve().parents[1],
                              timeout=15, capture_output=True)
        self.assertEqual(proc.returncode, expected)
        self.assertFalse(proc.stdout or proc.stderr)

    def save(self):
        return keep.preserve_spares(self.home, self.target, account="A", generation=1, authority=self.manager)

    def read(self):
        return keep.reverify_spares(self.target, account="A", generation=1, authority=self.reader)

    def refused(self, action, reason=None):
        with self.assertRaises(keep.PreservationError) as error:
            action()
        if reason:
            self.assertEqual(str(error.exception), reason)
        for value in (str(self.root), pool.ONE, "private-secret", "private-opaque", self.row()["key"]):
            self.assertNotIn(value, repr(error.exception))

    def blocked(self, reason=None):
        before = fixtures.fingerprint(self.home)
        with patch.object(restore, "_transfer") as transfer:
            self.refused(self.save, reason)
            transfer.assert_not_called()
        self.assertEqual(before, fixtures.fingerprint(self.home))
        self.assertEqual(list(self.parent.iterdir()), [])

    def copied(self, path):
        return self.target / path.relative_to(self.home)

    def test_intact_profile_is_complete_private_and_never_activates(self):
        fixtures.state(self.store, 33)
        (self.folder / "SOUL.md").chmod(0o400)
        self.assertEqual(spares.classify_spares(self.home).issue, "unproven-provenance")
        before = fixtures.fingerprint(self.home)
        with patch.object(Path, "home", side_effect=AssertionError):
            result = self.save()
        self.assertEqual(before, fixtures.fingerprint(self.home))
        self.assertFalse(result.activation_allowed)
        self.assertEqual(result, self.read())
        self.assertIsNone(inv.inventory(self.home).sources)
        self.assertFalse(self.copied(self.cfg).exists())
        self.assertFalse(self.copied(self.profile).exists())
        for path in (self.pool, self.folder, *self.folder.rglob("*")):
            copy = self.copied(path)
            self.assertFalse(path.samefile(copy))
            mode = 0o700 if path.is_dir() else path.stat().st_mode & 0o600
            self.assertEqual(stat.S_IMODE(copy.stat().st_mode), mode)
            if path.is_file():
                self.assertTrue(path.read_bytes() == copy.read_bytes())
        grant = self.reader.current("A")
        for value in (pool.ONE, "private-", self.row()["key"], str(self.root)):
            self.assertNotIn(value, repr(result) + repr(grant))
            self.assertNotIn(value.encode(), grant.evidence)

    def test_unlisted_take_and_arbitrary_name_preserve_payloads_and_empty_folders(self):
        self.candidate(pool.TWO)
        self.candidate("other-folder")
        fixtures.state(self.store, 34, pool.ONE)
        fixtures.sql(self.store, "UPDATE sessions SET hidden=1, archived=1")
        (self.folder / "uploads/nested/empty").mkdir(parents=True)
        (self.folder / "uploads/nested/data").write_bytes(b"\0" * 123 + b"\xff")
        (self.folder / ".opaque").touch()
        self.assertEqual(spares.classify_spares(self.home).issue, "unlisted-profile")
        self.save()
        for name in (pool.ONE, pool.TWO, "other-folder"):
            src = self.profile.parent / name
            expected = fixtures.fingerprint(src)
            actual = fixtures.fingerprint(self.copied(src))
            self.assertEqual(expected.keys(), actual.keys())
            self.assertTrue(all(actual[k][-1] == v[-1] for k, v in expected.items()))
        self.assertFalse(self.read().activation_allowed)

    def test_sqlite_only_opens_memory_and_the_external_control(self):
        fixtures.state(self.store, 34)
        connect = sqlite3.connect
        calls = []

        def observe(target, *args, **kwargs):
            calls.append(target)
            return connect(target, *args, **kwargs)

        with patch.object(sqlite3, "connect", observe):
            self.save()
            self.read()
        self.assertIn(":memory:", calls)
        self.assertTrue(set(calls) <= {":memory:", self.control, self.control.as_uri() + "?mode=ro"})

    def test_removed_row_before_publication_with_empty_pool(self):
        self.write()
        self.save()
        self.assertTrue(self.copied(self.folder).is_dir())
        self.assertTrue(self.copied(self.pool).is_file())

    def test_unlisted_without_pool_never_recreates_it(self):
        self.pool.rename(self.root / "detached")
        self.save()
        self.assertTrue(self.copied(self.folder).is_dir())
        self.assertFalse(self.copied(self.pool).exists())

    def test_interrupted_creation_blocks_even_another_intact_candidate(self):
        self.candidate(pool.TWO)
        other = self.profile.parent / pool.TWO
        for marker in (other / ".bipagents-making", other / ".bipagents-unfinished",
                       self.pool.with_suffix(".tmp"), self.cfg.with_name("agents-preparing.json")):
            marker.touch()
            self.blocked("unfinished")
            marker.rename(self.root / marker.name)
        (other / "config.yaml").rename(self.root / "incomplete")
        self.blocked("profile-config")

    def test_personal_or_incoherent_origin_stops_before_pool_or_database(self):
        with patch.object(spares, "_pool") as rows, patch.object(inv, "_database") as databases:
            self.record.write_text('{"preexisting":true}')
            self.blocked("ownership")
            self.record.rename(self.root / "record")
            self.cfg.write_text(self.cfg.read_text().replace(str(self.hub), "/untrusted"))
            self.blocked("ownership")
            rows.assert_not_called()
            databases.assert_not_called()

    def test_identity_conflict_with_declaration_route_or_duplicate(self):
        self.write(self.row(), self.row())
        self.blocked("pool-id")
        self.write(self.row() | {"upload_dir_host": "../../untrusted"})
        self.blocked("pool-route")
        self.write(self.row() | {"id": "../untrusted"})
        self.blocked("pool-id")
        self.write(self.row())
        self.cfg.write_text(self.cfg.read_text().replace("private-agent", pool.ONE))
        self.blocked("declared-agent")

    def test_project_homonym_or_foreign_session_cannot_be_claimed(self):
        fixtures.state(self.store, 34, pool.ONE)
        fixtures.sql(self.store, "UPDATE sessions SET profile_name='private-agent'")
        self.blocked("session-owner")
        self.candidate("private-project")
        self.blocked("identity")

    def test_undeclared_name_never_authorized_as_bridge_agent(self):
        fixtures.state(self.store, 33, pool.ONE)
        fixtures.sql(self.bridge, f"UPDATE threads SET agent='{pool.ONE}' WHERE agent='private-agent'")
        self.blocked("unknown-agent")

    def test_journals_even_empty_without_main_or_on_declared_stores(self):
        for index, database in enumerate((self.store, self.bridge, self.named, self.other)):
            for suffix in ("-wal", "-shm", "-journal"):
                path = database.with_name(database.name + suffix)
                path.touch()
                self.blocked("journal")
                path.rename(self.root / (str(index) + suffix))

    def test_unknown_nested_journal_is_not_silently_discarded(self):
        (self.folder / "uploads/unknown.db-wal").touch()
        self.blocked("journal")

    def test_change_during_bridge_check_invalidates_even_opaque_files(self):
        original = inv._bridge

        def change(*args):
            os.utime(self.folder / "SOUL.md", (1, 1))
            return original(*args)

        with patch.object(inv, "_bridge", change):
            self.refused(self.save, "changed")
        self.assertFalse(list(self.parent.iterdir()))

    def test_unsafe_opaque_entry_and_link_are_never_followed(self):
        link = self.folder / "uploads/unknown"
        link.symlink_to(self.root)
        self.blocked("unsafe-entry")
        link.rename(self.root / "detached-link")
        os.link(self.cfg, link)
        self.blocked("unsafe-entry")

    def test_no_proof_or_unsupported_storage_fails_before_preflight(self):
        grant = self.manager.current("A")
        with patch.object(spares, "_preflight") as preflight:
            for bad in (None, replace(grant, protected_storage=False), replace(grant, synthetic_frozen=False),
                        replace(grant, generation=2), replace(grant, home_id=(0, 0)),
                        replace(grant, parent_id=(0, 0))):
                with patch.object(self.manager, "current", return_value=bad):
                    self.blocked()
            self.parent.chmod(0o755)
            self.blocked("private-directory")
            preflight.assert_not_called()

    def test_revocation_before_first_write_and_before_rename(self):
        grant = self.manager.current("A")
        with patch.object(self.manager, "current", side_effect=[grant, None]):
            self.blocked("authorization")
        with patch.object(self.manager, "current", side_effect=[grant, grant, None]):
            self.refused(self.save, "authorization")
        self.assertFalse(self.target.exists())
        self.assertTrue((self.parent / ".incomplete").is_dir())

    def test_no_candidates_or_stale_row_never_yield_an_empty_success(self):
        self.folder.rename(self.root / "elsewhere")
        self.blocked("stale-pool")
        self.write()
        self.blocked("no-candidates")

    def test_refuse_external_resources_or_unrepresentable_file_modes(self):
        self.write(self.row() | {"sandboxed": True})
        self.blocked("external-resources")
        self.write(self.row())
        (self.folder / "SOUL.md").chmod(0o700)
        self.blocked("file-mode")
        (self.folder / "SOUL.md").chmod(0o600)
        (self.folder / ".env").chmod(0o644)
        self.blocked("file-mode")

    def test_no_destination_under_source_even_if_authorized(self):
        self.parent = self.home / "scratch"
        self.parent.mkdir(mode=0o700)
        self.target = self.parent / "copy"
        grant = replace(self.manager.current("A"), destination=self.target,
                        parent_id=inv._stamp(self.parent.stat())[:2])
        with patch.object(self.manager, "current", return_value=grant):
            self.blocked("overlap")

    def test_preexisting_empty_destination_is_not_replaced(self):
        self.target.mkdir()
        before = fixtures.fingerprint(self.parent)
        self.refused(self.save, "destination-occupied")
        self.assertEqual(before, fixtures.fingerprint(self.parent))

    def test_competing_empty_destination_at_rename_is_not_replaced(self):
        real = restore.ctypes.CDLL
        occupied = []

        def compete(*args):
            self.target.mkdir()
            occupied.append(self.target.stat())
            return real(*args)

        with patch.object(restore.ctypes, "CDLL", compete):
            self.refused(self.save)
        self.assertTrue(os.path.samestat(occupied[0], self.target.stat()))
        self.assertFalse(list(self.target.iterdir()))
        self.refused(self.read, "unconfirmed")

    def test_corrupted_transfer_and_sensitive_errors_never_confirm(self):
        original = restore._transfer

        def corrupt(source, stage, entries):
            original(source, stage, entries)
            (stage / self.folder.relative_to(self.home) / ".env").write_bytes(b"corrupt")

        with patch.object(restore, "_transfer", corrupt):
            self.refused(self.save, "copy-integrity")
        self.assertFalse(self.target.exists())
        with patch.object(self.reader, "current", side_effect=ValueError("private-secret")):
            self.refused(self.read, "authorization")

    def test_late_change_to_source_before_rename(self):
        original = restore._transfer

        def change(*args):
            original(*args)
            os.utime(self.folder / ".env", (1, 1))

        with patch.object(restore, "_transfer", change):
            self.refused(self.save, "changed")
        self.assertFalse(self.target.exists())

    def test_cold_read_without_source_and_no_write(self):
        before = fixtures.fingerprint(self.home)
        self.child("publish")
        self.assertEqual(before, fixtures.fingerprint(self.home))
        self.home.rename(self.root / "offline")
        before = fixtures.fingerprint(self.root)
        self.child("read")
        self.child("read")
        self.assertEqual(before, fixtures.fingerprint(self.root))

    def test_kill_during_first_file_leaves_unusable_stage(self):
        self.child("partial", -signal.SIGKILL)
        self.assertFalse(self.target.exists())
        self.assertTrue((self.parent / ".incomplete").is_dir())
        before = fixtures.fingerprint(self.parent)
        self.child("read", 41)
        self.refused(self.save, "destination-occupied")
        self.assertEqual(before, fixtures.fingerprint(self.parent))

    def test_kill_after_rename_no_adoption_or_overwrite(self):
        self.child("before", -signal.SIGKILL)
        self.assertTrue(self.target.is_dir())
        before = fixtures.fingerprint(self.parent)
        self.child("read", 41)
        self.refused(self.save, "destination-occupied")
        self.assertEqual(before, fixtures.fingerprint(self.parent))

    def test_kill_after_confirmation_can_reverify(self):
        self.child("after", -signal.SIGKILL)
        self.home.rename(self.root / "offline")
        self.child("read")

    def test_same_size_edit_and_local_manifest_fail(self):
        self.save()
        path = self.copied(self.folder / ".env")
        path.write_bytes(b"x" * path.stat().st_size)
        self.refused(self.read, "copy-integrity")
        (self.target / "manifest").write_bytes(self.reader.current("A").evidence)
        (self.target / "manifest").chmod(0o600)
        self.refused(self.read, "copy-integrity")

    def test_replaced_identical_file_rejected(self):
        self.save()
        path = self.copied(self.folder / ".env")
        replacement = self.root / "replacement"
        replacement.write_bytes(path.read_bytes())
        replacement.chmod(0o600)
        path.rename(self.root / "former")
        replacement.rename(path)
        self.refused(self.read, "copy-integrity")

    def test_revocation_and_change_during_final_authority_read(self):
        self.save()
        grant = self.reader.current("A")
        with patch.object(self.reader, "current", side_effect=[grant, None]):
            self.refused(self.read)

        def change():
            yield grant
            self.copied(self.folder / ".env").write_bytes(b"changed")
            yield grant

        with patch.object(self.reader, "current", side_effect=change()):
            self.refused(self.read, "changed")

    def test_tampered_external_receipt_or_replay_does_not_verify(self):
        self.save()
        self.manager.write("UPDATE grants SET generation=2")
        self.refused(self.read)
        self.refused(lambda: keep.reverify_spares(self.target, account="A", generation=2, authority=self.reader),
                     "unconfirmed")
        self.manager.write("UPDATE grants SET generation=1, evidence=X'01'")
        self.refused(self.read, "unconfirmed")
