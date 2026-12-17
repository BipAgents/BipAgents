"""Simulated transitions only, with the real offline snapshot and fabricated homes."""
import json
import os
import sqlite3
import subprocess
import sys
import unittest
from contextlib import closing
from dataclasses import asdict, replace
from pathlib import Path
from unittest.mock import patch

import test_migration_inventory as fixtures
from bipinstall import migration_pause as mp
from bipinstall import migration_snapshot as snap
from bipinstall import space

BRIDGE = space.BRIDGE
HUB = "hermes-gateway.service"
PROJECT = "bipagents-space-private-project.service"
BROWSER = "bipagents-browser-private-agent.service"
BACKUP = "bipagents-backup.service"
TIMERS = space.TIMERS
ACTIVE = {BRIDGE, HUB, PROJECT, BROWSER, TIMERS[0], TIMERS[2]}
JOBS = {BACKUP, "bipagents-backup-check.service", "bipagents-backup-thin.service", "bipagents-refresh-browser.service",
        "bipagents-update.service"}


def unit(name, active):
    description = "BipAgents space of private-project (Hermes gateway)" if name == PROJECT else name
    timer = name in TIMERS
    return mp.Unit(True, True, description, "active" if active else "inactive",
                   ("waiting" if timer else "running") if active else "dead", False,
                   42 if active and not timer else 0, 0, "control-group", None)


class Manager:
    def __init__(self, home):
        self.home = home
        self.units = {n: unit(n, n in ACTIVE) for n in ACTIVE | JOBS | set(TIMERS)}
        self.revision = 8
        self.calls = []
        self.before = self.after = lambda action, names: True

    def observe(self):
        return mp.View(self.home, self.home.stat().st_uid, self.revision, True, self.units.copy())

    def change(self, name, **updates):
        self.units[name] = replace(self.units[name], **updates)

    def running(self):
        return {name for name, state in self.units.items() if state.active == "active"}

    def held(self):
        tokens = {u.barrier for u in self.units.values()}
        return len(tokens) == 1 and None not in tokens

    def apply(self, action, names, token, revision):
        if any(u.barrier != (None if action == "hold" else token) for u in self.units.values()):
            return False
        self.calls.append((action, names))
        if not self.before(action, names) or revision != self.revision:
            return False
        if action in ("hold", "release"):
            assert set(names) == set(self.units)
            for name in names:
                self.change(name, barrier=token if action == "hold" else None)
        else:
            assert action in ("start", "stop")
            name, = names
            assert (name in self.running()) == (action == "stop")
            self.units[name] = replace(unit(name, action == "start"), barrier=token)
        self.revision += 1
        return self.after(action, names)

    def targets(self, action):
        return [names[0] for verb, names in self.calls if verb == action]


def crash(home, scratch, state):
    manager = Manager(home)

    def cut_power(*args):
        state.write_text(json.dumps(asdict(manager.observe()), default=str))
        os._exit(73)

    with patch.object(snap, "_copy_profile_file", cut_power):
        with mp.paused_snapshot(home, scratch, manager):
            raise AssertionError("exposed incomplete copy")


class PauseTests(unittest.TestCase):
    def setUp(self):
        fixtures.InventoryTests.setUp(self)
        self.scratch = self.root / "protected"
        self.scratch.mkdir(mode=0o700)
        self.manager = Manager(self.home)
        self.folder = space.units_dir(self.home)
        self.folder.mkdir(parents=True)
        for name in self.manager.units.keys() - {BROWSER}:
            (self.folder / name).write_text("simulated")
        self.quadlets = self.home / ".config/containers/systemd"
        self.quadlets.mkdir(parents=True)
        (self.quadlets / BROWSER.replace(".service", ".container")).write_text("simulated")
        self.record_path = self.scratch / "pause-v1"
        self.enterContext(patch.object(space, "run", side_effect=AssertionError))
        self.enterContext(patch.object(Path, "home", side_effect=AssertionError))

    def copy(self):
        return mp.paused_snapshot(self.home, self.scratch, self.manager)

    def recover(self):
        mp.recover_pause(self.home, self.scratch, self.manager)

    def refused(self):
        with self.assertRaises(mp.PauseError) as error:
            with self.copy():
                self.fail("unexpected copy")
        self.assertNotIn("private-", str(error.exception))

    def preflight(self):
        self.refused()
        self.assertEqual(self.manager.calls, [])
        self.assertEqual(list(self.scratch.iterdir()), [])

    def assert_restored(self, initial=ACTIVE):
        self.assertEqual(self.manager.running(), initial)
        self.assertTrue(all(u.barrier is None for u in self.manager.units.values()))
        self.assertFalse(self.record_path.exists())
        self.assertTrue(set(self.manager.targets("start")) <= initial)

    def test_real_copy_wal_files_held_through_cleanup(self):
        upload = self.profile / "uploads/example"
        upload.parent.mkdir()
        upload.write_text("fabricated")
        m = self.manager
        original = snap._copy

        def guarded_copy(*args):
            self.assertTrue(m.held())
            self.assertFalse(m.running())
            for name in m.units:
                self.assertFalse(m.apply("start", (name,), "foreign", m.revision))
            return original(*args)

        with closing(sqlite3.connect(self.bridge)) as db, patch.object(snap, "_copy", guarded_copy):
            db.execute("UPDATE threads SET version=77")
            db.commit()
            before = fixtures.fingerprint(self.home)
            with self.copy() as snapshot:
                self.assertEqual((snapshot.root / upload.relative_to(self.home)).read_text(), "fabricated")
                copied = snapshot.root / self.bridge.relative_to(self.home)
                with closing(sqlite3.connect(copied.as_uri() + "?immutable=1", uri=True)) as image:
                    self.assertEqual(image.execute("SELECT DISTINCT version FROM threads").fetchall(), [(77,)])
                self.assertFalse(snapshot.inventory.activation_allowed)
                self.assertTrue(m.held())
                self.assertFalse(m.running())
                self.assertEqual(self.record_path.stat().st_mode & 0o777, 0o600)
                self.assertNotIn(b"private-", self.record_path.read_bytes())
                with self.assertRaises(mp.PauseError):
                    self.recover()
                self.refused()
                self.assertTrue(m.held())
                self.assertFalse(m.targets("start"))
            self.assertEqual(before, fixtures.fingerprint(self.home))
        self.assertFalse(snapshot.root.exists())
        self.assertEqual(list(self.scratch.iterdir()), [])
        self.assertEqual(m.targets("stop")[:3], [TIMERS[0], TIMERS[2], BRIDGE])
        self.assertCountEqual(m.targets("stop"), ACTIVE)
        self.assertEqual(m.targets("start"), m.targets("stop")[::-1])
        self.assert_restored()

    def test_inactive_gateway_browser_and_timers_stay_down(self):
        for name in ACTIVE - {BRIDGE}:
            self.manager.units[name] = unit(name, False)
        for initial in ({BRIDGE}, set()):
            self.manager.units[BRIDGE] = unit(BRIDGE, bool(initial))
            self.manager.calls.clear()
            with self.copy():
                self.assertFalse(self.manager.running())
            self.assert_restored(initial)

    def test_alternate_managed_hub(self):
        alt = "bipagents-hermes.service"
        (self.folder / HUB).rename(self.folder / alt)
        self.manager.units[alt] = self.manager.units.pop(HUB)
        with self.copy():
            self.assertFalse(self.manager.running())
        self.assert_restored(ACTIVE - {HUB} | {alt})

    def test_personal_and_ambiguous_origins_never_touch_manager(self):
        with patch.object(self.manager, "observe") as observe:
            for marker in ('{"preexisting":true}', '{"preexisting":true,"coexist":true}', "{}", "{"):
                self.record.write_text(marker)
                self.preflight()
            self.record.unlink()
            config = self.cfg.read_text()
            for extra in ('coexist_hermes=true', 'rust_agent=true', 'home="elsewhere"', 'broken=?'):
                self.cfg.write_text(config.replace("[hermes]", "[hermes]\n" + extra))
                self.preflight()
            self.cfg.write_text(config + '\n[spaces]\nstart="custom"')
            self.preflight()
            self.cfg.write_text(config)
            self.history.write_text('{"done":[]}')
            self.preflight()
            observe.assert_not_called()

    def test_units_disagree_or_cannot_be_identified(self):
        for extra in ("hermes-gateway-personal.service", "bipagents-hermes.service",
                      "bipagents-backup-other.service", "bipagents-space-unknown.service",
                      space.MOUNTER, "bipagents-other.timer"):
            with self.subTest(extra=extra):
                path = self.folder / extra
                path.write_text("unidentified")
                self.manager.units[extra] = unit(extra, True)
                self.preflight()
                del self.manager.units[extra]
                path.unlink()
        for name in (HUB, BRIDGE, PROJECT, BROWSER, TIMERS[1]):
            saved = self.manager.units.pop(name)
            self.preflight()
            self.manager.units[name] = saved
        for name in (BRIDGE, HUB, PROJECT, "bipagents-backup-check.service", "bipagents-backup-thin.service", "bipagents-update.service"):
            (self.folder / name).unlink()
            saved = self.manager.units.pop(name)
            self.preflight()
            self.manager.units[name] = saved
            (self.folder / name).write_text("simulated")
        (self.folder / PROJECT).unlink()
        (self.folder / PROJECT).symlink_to(self.folder / HUB)
        self.preflight()

    def test_preflight_bad_states_and_foreign_managers(self):
        m = self.manager
        for name, update in ((BRIDGE, dict(job=True)), (HUB, dict(managed=False)),
                             (HUB, dict(loaded=False)),
                             (PROJECT, dict(description="personal")), (PROJECT, dict(kill_mode="process")),
                             (TIMERS[2], dict(sub="elapsed")), (BACKUP, dict(control_pid=2)),
                             (BACKUP, dict(main_pid=5)), (BROWSER, dict(active="activating")),
                             (BRIDGE, dict(barrier="foreign")), (HUB, dict(main_pid=True))):
            saved = m.units[name]
            m.change(name, **update)
            self.preflight()
            m.units[name] = saved
        for name in JOBS:
            m.units[name] = unit(name, True)
            self.preflight()
            m.units[name] = unit(name, False)
        for update in (dict(complete=False), dict(uid=-1), dict(home=self.root), dict(revision=None)):
            with patch.object(m, "observe", return_value=replace(m.observe(), **update)):
                self.preflight()

    def test_private_dedicated_scratch_required(self):
        original = self.scratch
        self.scratch.chmod(0o755)
        self.preflight()
        original.chmod(0o700)
        self.scratch = self.home / "scratch"
        self.scratch.mkdir(mode=0o700)
        self.preflight()
        self.scratch = original
        self.record_path.symlink_to(self.cfg)
        self.refused()
        with self.assertRaises(mp.PauseError):
            self.recover()
        self.assertFalse(self.manager.calls)

    def test_manager_error_is_opaque(self):
        with patch.object(self.manager, "observe", side_effect=OSError("private-path")):
            self.preflight()

    def test_unconfirmed_barrier_or_stop_prevents_copy_and_resume(self):
        m = self.manager

        def faulty(action, names):
            if action == "hold":
                m.change(BACKUP, barrier=None)
            return True

        m.after = faulty
        with patch.object(snap, "snapshot_databases") as copy:
            self.refused()
            copy.assert_not_called()
        self.assertEqual([a for a, _ in m.calls], ["hold"])
        with self.assertRaises(mp.PauseError):
            self.recover()
        self.assertFalse(m.targets("start"))

    def test_partial_stop_failure_before_and_after_effect(self):
        for hook in ("before", "after"):
            m = self.manager = Manager(self.home)
            setattr(m, hook, lambda action, names: not (action == "stop" and names == (BRIDGE,)))
            with patch.object(snap, "snapshot_databases") as copy:
                self.refused()
                copy.assert_not_called()
            self.assertTrue(m.held())
            self.assertFalse(m.targets("start"))
            stopped = ACTIVE - m.running()
            self.assertEqual(stopped, {TIMERS[0], TIMERS[2]} | ({BRIDGE} if hook == "after" else set()))
            self.refused()
            self.recover()
            self.assertCountEqual(m.targets("start"), stopped)
            self.assert_restored()
            with self.assertRaises(mp.PauseError):
                self.recover()

    def test_missing_stop_despite_success_or_residual_pid(self):
        m = self.manager

        def faulty(action, names):
            if action == "stop" and names == (BRIDGE,):
                m.change(BRIDGE, main_pid=51)
            return True

        m.after = faulty
        with patch.object(snap, "snapshot_databases") as copy:
            self.refused()
            copy.assert_not_called()
        with self.assertRaises(mp.PauseError):
            self.recover()
        self.assertTrue(m.held())
        self.assertFalse(m.targets("start"))

    def test_interrupted_resume_before_and_after_effect(self):
        for hook in ("before", "after"):
            m = self.manager = Manager(self.home)

            def interrupt(action, names):
                if action == "start" and names == (BRIDGE,):
                    raise KeyboardInterrupt
                return True

            setattr(m, hook, interrupt)
            with self.assertRaises(KeyboardInterrupt):
                with self.copy():
                    pass
            self.assertTrue(m.held())
            self.assertFalse(m.running().intersection(TIMERS))
            self.assertEqual(BRIDGE in m.running(), hook == "after")
            setattr(m, hook, lambda action, names: True)
            m.calls.clear()
            remaining = ACTIVE - m.running()
            self.recover()
            self.assertCountEqual(m.targets("start"), remaining)
            self.assert_restored()

    def test_rejected_snapshot_and_consumer_interruption_require_explicit_recovery(self):
        m = self.manager
        with patch.object(snap, "_copy", side_effect=OSError("private-disk")):
            with self.assertRaises(snap.SnapshotError):
                with self.copy():
                    self.fail("unexpected copy")
        self.assertTrue(m.held())
        self.assertFalse(m.targets("start"))
        self.recover()
        self.assert_restored()
        m.calls.clear()
        with self.assertRaises(KeyboardInterrupt):
            with self.copy() as snapshot:
                raise KeyboardInterrupt
        self.assertFalse(snapshot.root.exists())
        self.assertTrue(m.held())
        self.assertFalse(m.targets("start"))
        self.recover()
        self.assert_restored()

    def test_restart_and_exit_during_copy_invalidates_result(self):
        original = snap._copy_profile_file
        m = self.manager

        def race(*args):
            result = original(*args)
            m.revision += 2  # restart and exit, now indistinguishable by PID alone
            return result

        with patch.object(snap, "_copy_profile_file", race):
            self.refused()
        with self.assertRaises(mp.PauseError):
            self.recover()
        self.assertFalse(m.running())
        self.assertTrue(m.held())
        self.assertFalse(m.targets("start"))

    def test_changes_during_consumption_block_resume_even_after_reopen(self):
        m = self.manager
        with self.assertRaises(mp.PauseError):
            with self.copy():
                self.record.write_text('{"preexisting":true}')
        with self.assertRaises(mp.PauseError):
            self.recover()
        self.assertFalse(m.targets("start"))
        self.assertTrue(m.held())

    def test_lost_guard_job_or_changed_unit_set_during_copy(self):
        m = self.manager
        with self.assertRaises(mp.PauseError):
            with self.copy():
                m.change(TIMERS[1], barrier=None)
        baseline = m.units.copy()
        for name, update in ((BACKUP, dict(job=True)), (PROJECT, dict(main_pid=6)),
                             (HUB, dict(active="active", sub="running", main_pid=3))):
            m.units = baseline.copy()
            m.change(TIMERS[1], barrier=m.units[BRIDGE].barrier)
            m.change(name, **update)
            with self.assertRaises(mp.PauseError):
                self.recover()
        m.units = baseline.copy()
        m.change(TIMERS[1], barrier=m.units[BRIDGE].barrier)
        m.units["hermes-gateway-other.service"] = unit(HUB, True)
        with self.assertRaises(mp.PauseError):
            self.recover()
        self.assertFalse(m.targets("start"))

    def test_corrupt_record_and_replaced_account_evidence(self):
        m = self.manager
        with self.assertRaises(KeyboardInterrupt):
            with self.copy():
                raise KeyboardInterrupt
        raw = self.record_path.read_bytes()
        for bad in (raw[:-2], raw + b"?", bytes([raw[0] ^ 1]) + raw[1:], b""):
            self.record_path.write_bytes(bad)
            with self.assertRaises(mp.PauseError):
                self.recover()
        self.record_path.write_bytes(raw)
        self.cfg.write_text(self.cfg.read_text() + "\n# changed\n")
        with self.assertRaises(mp.PauseError):
            self.recover()
        self.assertFalse(m.targets("start"))
        self.assertTrue(m.held())

    def test_missing_database_before_hold(self):
        self.other.unlink()
        self.preflight()

    def test_changed_journal_during_consumption_prevents_automatic_restart(self):
        with self.assertRaises(mp.PauseError):
            with self.copy():
                self.record_path.write_bytes(b"damaged")
        self.assertTrue(self.manager.held())
        self.assertFalse(self.manager.targets("start"))

    def test_new_unit_on_disk_after_hold_blocks_first_stop(self):
        def changed(action, names):
            if action == "hold":
                (self.folder / "hermes-gateway-extra.service").write_text("personal")
            return True

        self.manager.after = changed
        self.refused()
        self.assertFalse(self.manager.targets("stop"))
        self.assertFalse(self.manager.targets("start"))

    def test_no_further_start_after_unconfirmed_resume(self):
        m = self.manager

        def skipped(action, names):
            if action == "start":
                m.change(names[0], active="inactive", sub="dead", main_pid=0)
            return True

        m.after = skipped
        with self.assertRaises(mp.PauseError):
            with self.copy():
                pass
        self.assertEqual(len(m.targets("start")), 1)
        self.assertTrue(m.held())
        with self.assertRaises(mp.PauseError):
            self.recover()
        self.assertEqual(len(m.targets("start")), 1)

    def test_refused_release_can_be_retried_without_replaying_starts(self):
        m = self.manager
        m.before = lambda action, names: action != "release"
        with self.assertRaises(mp.PauseError):
            with self.copy():
                pass
        self.assertTrue(m.held())
        self.assertEqual(m.running(), ACTIVE)
        m.before = lambda action, names: True
        m.calls.clear()
        self.recover()
        self.assertEqual([a for a, _ in m.calls], ["release"])
        self.assert_restored()

    def test_process_exit_in_real_copy_then_fresh_coordinator(self):
        state = self.root / "simulator.json"
        result = subprocess.run([sys.executable, "-IB", "-c", """
import sys
from pathlib import Path
sys.path[:0] = sys.argv[1:3]
from test_migration_pause import crash
crash(*map(Path, sys.argv[3:]))
""", str(Path(__file__).resolve().parents[1]), str(Path(__file__).resolve().parent),
            str(self.home), str(self.scratch), str(state)], check=False, timeout=15)
        self.assertEqual(result.returncode, 73)
        data = json.loads(state.read_text())
        m = self.manager = Manager(self.home)
        m.units = {n: mp.Unit(**s) for n, s in data["units"].items()}
        m.revision = data["revision"]
        self.assertFalse(m.running())
        self.assertTrue(m.held())
        orphan, = [p for p in self.scratch.iterdir() if p != self.record_path]
        self.assertTrue(orphan.is_dir())
        self.refused()
        self.assertFalse(m.calls)
        self.recover()
        self.assert_restored()
        self.assertTrue(orphan.exists())
        self.refused()  # a dirty scratch directory must never become the next copy
