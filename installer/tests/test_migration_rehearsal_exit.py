"""Hard exits spanning capture, service restart and publication in an offline rehearsal."""
import json
import os
import subprocess
import sys
import unittest
from dataclasses import asdict
from pathlib import Path
from unittest.mock import patch

import test_migration_inventory as fixtures
import test_migration_pause as services
from bipinstall import migration_pause as pause
from bipinstall import migration_restore as restore


def interrupt(home, scratch, destination, evidence, when):
    manager = services.Manager(home)

    def cut():
        evidence.write_text(json.dumps({"state": asdict(manager.observe()), "calls": manager.calls},
                                       default=str))
        os._exit(73)

    def after(action, _):
        if (when == "partial-restart" and action == "start") or (when == "release" and action == "release"):
            cut()
        return True

    manager.after = after
    publish = restore._publish

    def stop_at_publication(*args):
        if when == "pre-publish":
            cut()
        publish(*args)
        if when == "post-publish":
            cut()

    def before_transfer(*_):
        if when == "pre-transfer":
            cut()
        return transfer(*_)

    transfer = restore._transfer
    with patch.object(restore, "_transfer", before_transfer), patch.object(restore, "_publish", stop_at_publication):
        pause.rehearse_restoration(home, scratch, manager, destination)
    raise AssertionError("missed cut")


class ExitTests(unittest.TestCase):
    def setUp(self):
        services.PauseTests.setUp(self)
        self.destination = self.root / "copy"
        self.memory = self.profile / "memories" / "MEMORY.md"
        self.memory.parent.mkdir()
        self.memory.write_bytes(b"synthetic memory")
        self.before = fixtures.fingerprint(self.home)

    def cut(self, when):
        evidence = self.root / "simulation.json"
        here = Path(__file__).resolve().parent
        result = subprocess.run([sys.executable, "-IB", "-c", """
from pathlib import Path
import sys
sys.path[:0] = sys.argv[1:3]
from test_migration_rehearsal_exit import interrupt
interrupt(*map(Path, sys.argv[3:-1]), sys.argv[-1])
""", str(here.parent), str(here), str(self.home), str(self.scratch), str(self.destination),
            str(evidence), when], check=False, timeout=15)
        self.assertEqual(result.returncode, 73)
        data = json.loads(evidence.read_text())
        self.manager.units = {n: pause.Unit(**s) for n, s in data["state"]["units"].items()}
        self.manager.revision = data["state"]["revision"]
        self.manager.calls = data["calls"]
        self.assertEqual(self.before, fixtures.fingerprint(self.home))

    def test_partial_restart_explicit_recovery_exactly_once(self):
        self.cut("partial-restart")
        self.assertEqual(len(self.manager.running()), 1)
        self.assertTrue(self.manager.held())
        self.assertFalse(self.destination.exists())
        pause.recover_pause(self.home, self.scratch, self.manager)
        services.PauseTests.assert_restored(self)
        self.assertCountEqual(self.manager.targets("start"), services.ACTIVE)
        self.assertEqual(self.before, fixtures.fingerprint(self.home))

    def test_release_without_confirmation_never_restarts_again(self):
        self.cut("release")
        self.assertTrue(self.record_path.exists())
        self.assertFalse(self.manager.held())
        self.assertEqual(self.manager.running(), services.ACTIVE)
        self.assertFalse(self.destination.exists())
        count = len(self.manager.calls)
        with self.assertRaises(pause.PauseError):
            pause.recover_pause(self.home, self.scratch, self.manager)
        self.assertEqual(len(self.manager.calls), count)
        self.assertTrue(self.record_path.exists())

    def check_replay(self, when, published):
        self.cut(when)
        services.PauseTests.assert_restored(self)
        self.assertEqual(self.destination.exists(), published)
        residue = fixtures.fingerprint(self.scratch)
        self.assertGreater(len(residue), 1)
        prior = fixtures.fingerprint(self.destination) if published else None
        if prior:
            self.assertEqual((self.destination / self.memory.relative_to(self.home)).read_bytes(),
                             b"synthetic memory")
        count = len(self.manager.calls)
        with self.assertRaises(pause.PauseError):
            pause.rehearse_restoration(self.home, self.scratch, self.manager, self.root / "retry")
        self.assertEqual(len(self.manager.calls), count)
        fresh = self.root / "new-scratch"
        fresh.mkdir(mode=0o700)
        if prior:
            with self.assertRaises(restore.RestoreError):
                pause.rehearse_restoration(self.home, fresh, self.manager, self.destination)
            self.assertEqual(len(self.manager.calls), count)
        # A fresh attempt must reflect current data, never the abandoned directory.
        self.memory.write_bytes(b"new")
        before = fixtures.fingerprint(self.home)
        target = self.root / "retry"
        ref = pause.rehearse_restoration(self.home, fresh, self.manager, target)
        self.assertFalse(ref.inventory.activation_allowed)
        self.assertEqual((target / self.memory.relative_to(self.home)).read_bytes(), b"new")
        self.assertEqual(before, fixtures.fingerprint(self.home))
        self.assertEqual(residue, fixtures.fingerprint(self.scratch))
        if prior:
            self.assertEqual(prior, fixtures.fingerprint(self.destination))

    def test_before_transfer(self):
        self.check_replay("pre-transfer", False)

    def test_before_publication(self):
        self.check_replay("pre-publish", False)

    def test_after_publication_before_final_check(self):
        self.check_replay("post-publish", True)
