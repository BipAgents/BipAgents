"""Private lab only. Exercise a warm journal at the last check before writing."""
import hashlib
import os
import unittest
from contextlib import ExitStack
from dataclasses import replace
from unittest.mock import patch

import test_migration_private_supports as supports
from bipinstall import migration_inventory as inv
from bipinstall import migration_private_supports as private
from bipinstall import migration_restore as restore
from bipinstall import migration_restore_evidence as proof
from bipinstall import migration_snapshot as snap


def original_residue(plan):
    digest = hashlib.sha256()
    for path in private._roots(plan):
        with ExitStack() as stack:
            tree = inv._Tree(path, stack)
            digest.update(proof._json(inv._stamp(tree.owner)))
            for name, stamp in restore._entries(tree):
                digest.update(proof._json([str(name), stamp]))
            tree.recheck()
    return digest.hexdigest()


class ResidueTests(unittest.TestCase):
    setUp = supports.PrivateTests.setUp
    start = supports.PrivateTests.start
    refused = supports.PrivateTests.refused

    def test_same_wire_format_including_long_names_and_empty_directories(self):
        plan = replace(self.first, reserves=self.root / "reserves/copy")
        plan.reserves.parent.mkdir(mode=0o700)
        for root in private._roots(plan):
            (root / ".incomplete/empty").mkdir(parents=True)
            (root / 'quote"\\\n-É').touch()
            deep = root.joinpath(*("x" * 100 for _ in range(6)))
            deep.mkdir(parents=True)
            (deep / "leaf").touch()
        expected = original_residue(plan)
        self.assertEqual(private._residue(plan), expected)
        names = []

        def encode(name, stamp):
            names.append(name)
            return proof._json([name, stamp])

        self.assertEqual(private._residue(plan, encode), expected)
        self.assertTrue(names)
        self.assertLessEqual(max(map(len, names)), 512)

    def test_full_stamp_and_name_are_required_and_cache_is_bounded(self):
        encode = self.start()._owner.journal._encode
        stamp = inv._stamp(self.note.stat())
        self.assertEqual(encode("leaf", stamp), proof._json(["leaf", stamp]))
        for index in range(len(stamp)):
            changed = list(stamp)
            changed[index] += 1
            self.assertEqual(encode("leaf", tuple(changed)), proof._json(["leaf", changed]))
        for i in range(1030):
            self.assertEqual(encode(str(i), stamp), proof._json([str(i), stamp]))
        self.assertEqual(encode.cache_info().currsize, 1024)

    def test_recheck_detects_permission_change_after_enumeration(self):
        journal = self.start()._owner.journal
        target = self.first.profiles / self.note.relative_to(self.home)
        original = inv._Tree.recheck
        injected = []

        def change(tree):
            if tree.home == self.first.profiles.parent:
                target.chmod(0o622)
                injected.append(True)
            original(tree)

        with patch.object(inv._Tree, "recheck", change), self.assertRaisesRegex(inv._Refusal, "unsafe-entry"):
            journal.check()
        self.assertEqual(injected, [True])

    def before_write(self, mutate):
        late = self.note.with_name("zz-late")
        late.write_bytes(b"synthetic")
        session = self.start()
        self.note.write_text("second")
        second = self.lab.approve(2)
        session.catchup(second)
        self.assertTrue(second.profiles.exists())
        self.manager.calls.clear()
        plan = self.lab.approve(3)
        snapshot = plan.scratch / ".snapshot"
        rel = self.note.relative_to(self.home)
        old = self.first.scratch / ".snapshot" / rel
        copy, check = snap._copy_profile_file, snap.scope.check
        injected, seen = [], []

        def intercept(tree, path, target):
            if path != late.relative_to(self.home):
                return copy(tree, path, target)
            calls = 0

            def at_boundary():
                nonlocal calls
                calls += 1
                if calls == 2:
                    mutate(old)
                    injected.append(target)
                check()

            with patch.object(snap.scope, "check", at_boundary):
                return copy(tree, path, target)

        with patch.object(snap, "_copy_profile_file", intercept):
            self.refused(session.rehearse, plan, lambda: seen.append(True))
        self.assertEqual(injected, [snapshot / late.relative_to(self.home)])
        self.assertFalse(injected[0].exists() or seen)
        self.assertEqual((snapshot / rel).read_text(), "second")
        self.assertEqual((self.first.profiles / rel).read_text(), "before")
        self.assertEqual((second.profiles / rel).read_text(), "second")
        self.assertTrue(self.manager.held())
        self.assertFalse(self.manager.running() or self.manager.targets("start") or self.manager.targets("release"))
        self.assertEqual(self.lab.events()[-1][:2], [3, "allocated"])

    def test_old_deep_file_changed_same_size_and_mtime(self):
        def mutate(old):
            before = old.stat()
            parent = inv._stamp(old.parent.stat())
            old.write_text("attack")
            os.utime(old, ns=(before.st_atime_ns, before.st_mtime_ns))
            after = old.stat()
            self.assertEqual(inv._stamp(before)[:-1], inv._stamp(after)[:-1])
            self.assertNotEqual(before.st_ctime_ns, after.st_ctime_ns)
            self.assertEqual(inv._stamp(old.parent.stat()), parent)

        self.before_write(mutate)

    def test_old_file_substituted_with_identical_bytes(self):
        def swap(old):
            saved = old.rename(self.root / "saved")
            info = saved.stat()
            old.write_bytes(saved.read_bytes())
            old.chmod(info.st_mode & 0o777)
            os.utime(old, ns=(info.st_atime_ns, info.st_mtime_ns))
            self.assertNotEqual(old.stat().st_ino, info.st_ino)

        self.before_write(swap)

    def test_old_directory_moved_and_replaced(self):
        def move(old):
            old.parent.rename(self.root / "saved")
            old.parent.mkdir(mode=0o700)

        self.before_write(move)

    def test_old_symlink_substitution(self):
        def substitute(old):
            saved = old.rename(self.root / "saved")
            old.symlink_to(saved)

        self.before_write(substitute)

    def test_old_file_with_new_hard_link(self):
        self.before_write(lambda old: os.link(old, self.root / "extra"))

    def test_revocation_of_first_generation_before_write(self):
        self.before_write(lambda _: self.owner.write("UPDATE permits SET revoked=1 WHERE g=1"))
