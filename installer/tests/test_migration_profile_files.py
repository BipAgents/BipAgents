"""Profile data and SQLite must describe the same frozen installer home."""
import os
import sqlite3
import unittest
from contextlib import closing
from unittest.mock import patch

import test_migration_inventory as fixtures
from bipinstall import migration_snapshot as ms


class ProfileFilesTests(unittest.TestCase):
    def setUp(self):
        fixtures.InventoryTests.setUp(self)
        self.files = {}
        for folder in (self.hub, self.profile, self.project, self.other.parent):
            self.files[folder / "config.yaml"] = b"private-settings"
            for name in ("SOUL.md", "memories/USER.md", "memories/MEMORY.md",
                         "knowledge/page.md", "uploads/a/notes.txt", "uploads/empty"):
                path = folder / name
                path.parent.mkdir(parents=True, exist_ok=True)
                payload = b"" if name.endswith("/empty") else os.urandom(23)
                path.write_bytes(payload)
                self.files[path] = payload

    def snapshot(self):
        return ms.snapshot_databases(self.home, self.root, include_profile_files=True)

    def rejected(self):
        with self.assertRaises(ms.SnapshotError) as error:
            with self.snapshot():
                self.fail("unexpected combined snapshot")
        self.assertNotIn("private-", str(error.exception))
        self.assertEqual(list(self.root.iterdir()), [self.home])

    def test_exact_files_per_agent_excluding_credentials_and_cache(self):
        for name in (".env", "vault/key", "prompt-cache/old", "skills/example/SKILL.md"):
            path = self.profile / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"must stay outside")
        before = fixtures.fingerprint(self.home)
        with self.snapshot() as snap:
            actual = {self.home / p.relative_to(snap.root): p for p in snap.root.rglob("*") if p.is_file()}
            self.assertEqual(set(actual), self.files.keys() | {self.named, self.bridge, self.other})
            for source, data in self.files.items():
                self.assertEqual(actual[source].read_bytes(), data)
                self.assertEqual(actual[source].stat().st_mode & 0o777, 0o600)
            self.assertFalse(snap.inventory.activation_allowed)
            self.assertNotIn("private-", repr(snap))
        self.assertEqual(before, fixtures.fingerprint(self.home))
        self.assertFalse(snap.root.exists())

    def test_large_file_and_wal_at_the_same_time(self):
        path = self.profile / "uploads/big"
        payload = os.urandom(2 * 1024 * 1024 + 97)
        path.write_bytes(payload)
        path.chmod(0o400)
        with closing(sqlite3.connect(self.named)) as db:
            db.execute("UPDATE messages SET content='latest'")
            db.commit()
            before = fixtures.fingerprint(self.home)
            with self.snapshot() as snap:
                file = snap.root / path.relative_to(self.home)
                self.assertEqual(file.read_bytes(), payload)
                self.assertEqual(file.stat().st_mode & 0o777, 0o400)
                restored = snap.root / self.named.relative_to(self.home)
                with closing(sqlite3.connect(restored.as_uri() + "?immutable=1", uri=True)) as reader:
                    self.assertEqual(reader.execute("SELECT content FROM messages").fetchall(), [("latest",)])
            self.assertEqual(before, fixtures.fingerprint(self.home))

    def test_changes_during_database_copy_reject_whole_set(self):
        real = ms._copy
        for relative in ("memories/USER.md", "uploads/a/notes.txt", "config.yaml", "uploads/new"):
            path = self.profile / relative
            def change(*args):
                real(*args)
                path.write_bytes(b"changed")
            with self.subTest(relative=relative), patch.object(ms, "_copy", change):
                self.rejected()

    def test_late_change_after_staging_before_handoff(self):
        real = ms.inv._observe

        def late_change(*args):
            result = real(*args)
            (self.profile / "memories/USER.md").write_bytes(b"edited")
            return result

        with patch.object(ms.inv, "_observe", late_change):
            self.rejected()

    def test_links_and_special_files_are_never_followed(self):
        path = self.profile / "uploads/nested"
        for make in (lambda: path.symlink_to(self.cfg), lambda: path.symlink_to(self.cfg.parent),
                     lambda: os.link(self.cfg, path), lambda: os.mkfifo(path)):
            make()
            self.rejected()
            path.unlink()

    def test_invalid_layout_refuses_instead_of_skipping(self):
        (self.profile / "SOUL.md").unlink()
        (self.profile / "SOUL.md").mkdir()
        self.rejected()

    def test_damage_after_write_rejects_whole_set(self):
        real = ms._copy_profile_file
        def damage(*args):
            result = real(*args)
            args[-1].write_bytes(b"corrupted")
            return result
        with patch.object(ms, "_copy_profile_file", damage):
            self.rejected()

    def test_no_extra_files_in_original_database_mode(self):
        with ms.snapshot_databases(self.home, self.root) as snap:
            self.assertEqual(len([p for p in snap.root.rglob("*") if p.is_file()]), 3)
