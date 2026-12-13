"""One simulated supervisor, private SQLite witness and real installer checks."""
import json
import os
import signal
import sqlite3
import subprocess
import sys
import unittest
from contextlib import closing
from dataclasses import asdict, replace
from pathlib import Path
from unittest.mock import patch

import test_migration_inventory as fixtures
import test_migration_pause as services
import test_migration_private_supports as supports
from bipinstall import migration_handoff as handoff
from bipinstall import space


class Manager(services.Manager):
    """Model the loaded guards separately from the token. Never write drop-ins."""

    def __init__(self, home):
        super().__init__(home)
        self.reads = []
        self.loaded = {}
        self.inject = lambda args, view, text: (view, text)

    def apply(self, action, names, token, revision):
        result = super().apply(action, names, token, revision)
        if result and action == "hold":
            for name in names:
                folder = space.units_dir(self.home) / (name + ".d")
                paths = [] if name in (*space.TIMERS, space.BRIDGE) else [folder / space.DROP_IN]
                self.loaded[name] = paths + [folder / space.HOLD]
        if result and action == "release":
            self.loaded.clear()
        return result

    def inspect(self, args):
        view = self.observe()
        self.reads.append((args, view))
        assert args[:2] == ("systemctl", "--user")
        if args[2] == "list-units":
            out = "".join(f"{n} loaded {u.active} {u.sub} Test\n" for n, u in view.units.items())
        else:
            assert args[2] == "show"
            name = args[-1]
            unit = view.units[name]
            out = (f"Id={name}\nDescription={unit.description}\nLoadState=loaded\n"
                   f"ActiveState={unit.active}\nSubState={unit.sub}\nJob={int(unit.job)}\n"
                   f"MainPID={unit.main_pid}\nControlPID={unit.control_pid}\nKillMode={unit.kill_mode}\n"
                   f"DropInPaths={' '.join(map(str, self.loaded[name]))}\n")
        view, out = self.inject(args, view, out)
        return view, subprocess.CompletedProcess(args, 0, out, "")


class Preparation(unittest.TestCase):
    start = supports.PrivateTests.start
    refused = supports.PrivateTests.refused

    def setUp(self):
        supports.PrivateTests.setUp(self)
        self.manager = Manager(self.home)
        self.enterContext(patch.dict(os.environ, HOME=str(self.home)))
        os.environ.pop("BIPAGENTS_SPACE_DIR", None)
        self.bridge_command = self.enterContext(patch.object(space, "bridge_command", side_effect=AssertionError))
        self.migrate = self.enterContext(patch.object(space, "_migrate", side_effect=AssertionError))

    def tearDown(self):
        self.bridge_command.assert_not_called()
        self.migrate.assert_not_called()
        self.assertFalse((self.home / space.SPACE).exists())
        self.assertFalse(list(self.folder.glob("*.d")))

    def test_same_revision_barrier_and_units_through_last_installer_check(self):
        session = self.start()
        self.note.write_text("second")
        session.catchup(self.lab.approve(2))
        plan = self.lab.approve(3)
        self.manager.calls.clear()
        before = fixtures.fingerprint(self.home)
        snapshots = []
        compare = handoff.catchup._changed

        def capture(*args):
            snapshots.append(self.manager.observe())
            return compare(*args)

        with patch.object(handoff.catchup, "_changed", capture), \
                patch.object(space, "_verify_stopped", wraps=space._verify_stopped) as gate, \
                patch.object(handoff, "rehearse", wraps=handoff.rehearse) as shared:
            self.assertIsNone(session.rehearse_preparation(plan))
            shared.assert_called_once()
            gate.assert_called_once()
        stopped, = snapshots
        self.assertEqual(len({u.barrier for u in stopped.units.values()}), 1)
        self.assertTrue(all(u.barrier and u.active == "inactive" for u in stopped.units.values()))
        self.assertTrue(all(view == stopped for _, view in self.manager.reads))
        self.assertEqual([args[2] for args, _ in self.manager.reads], ["show"] * len(stopped.units) + ["list-units"])
        self.assertEqual([args[-1] for args, _ in self.manager.reads[:-1]], sorted(stopped.units))
        self.assertEqual(self.manager.calls[0], ("hold", tuple(sorted(stopped.units))))
        self.assertEqual(self.manager.calls[-1], ("release", self.manager.calls[0][1]))
        self.assertEqual(len(self.manager.calls), 2 + 2 * len(services.ACTIVE))
        self.assertCountEqual(self.manager.targets("stop"), services.ACTIVE)
        self.assertEqual(self.manager.targets("start"), self.manager.targets("stop")[::-1])
        services.PauseTests.assert_restored(self)
        self.assertEqual(fixtures.fingerprint(self.home), before)
        self.assertFalse(list(plan.profiles.parent.iterdir()))
        self.assertEqual(self.lab.events()[-1][:2], [3, "finished"])
        self.refused(self.route.reverify, plan)
        self.refused(session.rehearse_preparation, plan)

    def test_wrong_installer_home_or_redirect_before_consuming_seal(self):
        session = self.start()
        plan = self.lab.approve(2)
        for env in ({"HOME": str(self.root)}, {"BIPAGENTS_SPACE_DIR": str(self.root / "redirect")}):
            with patch.dict(os.environ, env):
                self.refused(session.rehearse_preparation, plan)
        self.refused(session.rehearse_preparation, replace(plan, account="other"))
        self.assertFalse(self.manager.calls or self.manager.reads)
        self.assertFalse(self.route.reverify(self.first).activation_allowed)

    def test_plain_manager_cannot_invent_loaded_guards(self):
        self.manager = services.Manager(self.home)
        session = self.start()
        self.refused(session.rehearse_preparation, self.lab.approve(2))
        self.assertFalse(self.manager.calls)
        self.assertEqual(self.lab.events()[-1][1], "sealed")

    def denied_during_check(self, change):
        session = self.start()
        plan = self.lab.approve(2)
        injected = []

        def inject(args, view, text):
            if args[2] == "list-units":
                injected.append(True)
                return change(view, text)
            return view, text

        self.manager.inject = inject
        self.refused(session.rehearse_preparation, plan)
        self.assertEqual(injected, [True])
        self.assertTrue(self.manager.held())
        self.assertFalse(self.manager.running() or self.manager.targets("start") or self.manager.targets("release"))
        self.assertEqual(self.lab.events()[-1][:2], [2, "allocated"])
        self.refused(self.route.reverify, self.first)
        self.refused(self.route.reverify, plan)
        return plan

    def test_brief_restart_even_if_final_reply_and_running_set_unchanged(self):
        def restart(view, text):
            for active in (True, False):
                self.manager.units[space.BRIDGE] = replace(services.unit(space.BRIDGE, active),
                                                          barrier=view.units[space.BRIDGE].barrier)
                self.manager.revision += 1
            return view, text

        plan = self.denied_during_check(restart)
        self.manager.calls.clear()
        self.refused(self.route.recover_pause, plan, self.manager)
        self.assertFalse(self.manager.calls)

    def test_reply_for_another_home(self):
        self.denied_during_check(lambda v, t: (replace(v, home=self.root), t))

    def test_reply_for_another_uid(self):
        self.denied_during_check(lambda v, t: (replace(v, uid=v.uid + 1), t))

    def test_different_barrier_same_units(self):
        def foreign(view, text):
            units = {n: replace(u, barrier="foreign") for n, u in view.units.items()}
            return replace(view, units=units), text
        self.denied_during_check(foreign)

    def test_smaller_scope_with_identical_show_output(self):
        self.denied_during_check(lambda v, t: (replace(v, units={}), t))

    def test_additional_loaded_browser(self):
        self.denied_during_check(lambda v, t: (v, t + "bipagents-browser-extra.service loaded inactive dead\n"))

    def test_installed_file_cannot_hide_omitted_loaded_unit(self):
        def omit(view, text):
            return view, "".join(line for line in text.splitlines(True) if not line.startswith(services.HUB + " "))
        self.denied_during_check(omit)

    def test_installer_rejects_missing_hold_despite_pause(self):
        self.manager.inject = lambda a, v, t: (v, t.replace(space.HOLD, "other.conf"))
        self.refused(self.start().rehearse_preparation, self.lab.approve(2))
        self.assertEqual(len(self.manager.reads), 1)
        self.assertTrue(self.manager.held())

    def test_installer_rejects_missing_permanent_gate(self):
        self.manager.inject = lambda a, v, t: (v, t.replace(space.DROP_IN, "other.conf"))
        self.refused(self.start().rehearse_preparation, self.lab.approve(2))
        self.assertTrue(self.manager.held())
        self.assertFalse(self.manager.targets("start"))

    def test_installer_rejects_residual_pid(self):
        self.manager.inject = lambda a, v, t: (v, t.replace("ControlPID=0", "ControlPID=12"))
        self.refused(self.start().rehearse_preparation, self.lab.approve(2))
        self.assertTrue(self.manager.held())

    def test_write_after_release_never_reaches_installer(self):
        session = self.start()
        self.note.write_text("latest")
        self.refused(session.rehearse_preparation, self.lab.approve(2))
        self.assertFalse(self.manager.reads)
        services.PauseTests.assert_restored(self)
        self.assertEqual(self.lab.events()[-1][:2], [2, "finished"])

    def test_same_length_write_during_last_read(self):
        def write(view, text):
            self.note.write_text("latest")
            return view, text
        self.denied_during_check(write)

    def test_committed_wal_during_last_read(self):
        with closing(sqlite3.connect(self.named)) as writer:
            def write(view, text):
                writer.execute("UPDATE messages SET content='other'")
                writer.commit()
                return view, text
            self.denied_during_check(write)

    def test_revocation_at_last_read_blocks_recovery(self):
        def revoke(view, text):
            self.owner.write("UPDATE permits SET revoked=1 WHERE g=1")
            return view, text
        plan = self.denied_during_check(revoke)
        self.manager.calls.clear()
        self.refused(self.route.recover_pause, plan, self.manager)
        self.assertFalse(self.manager.calls)

    def test_cut_before_return_then_only_explicit_private_recovery(self):
        self.lab.approve(1)
        plan = self.lab.approve(2)
        result = subprocess.run([sys.executable, "-IB", "-W", "error", "-c",
                                 "import sys; sys.path[:0]=['.', 'tests']; from pathlib import Path; "
                                 "from test_migration_preparation import interrupted; interrupted(Path(sys.argv[1]))",
                                 str(self.root)], cwd=Path(__file__).resolve().parents[1], capture_output=True, timeout=20)
        self.assertEqual(result.returncode, -signal.SIGKILL, result.stderr)
        self.assertEqual(self.lab.events()[-1][:2], [2, "allocated"])
        self.refused(self.route.reverify, self.first)
        self.refused(self.route.reverify, plan)
        supports.PrivateTests.child(self, "recover", 0)
        self.assertEqual(self.lab.events()[-1][:2], [2, "recovered"])
        self.refused(self.route.reverify, plan)
        supports.PrivateTests.child(self, "recover", 41)


def interrupted(root):
    home = root / "private-home"
    lab = supports.Lab(root, home, provision=False)
    manager = Manager(home)
    session = lab.route.capture(lab.plan(1), manager)
    verify = space._verify_stopped

    def cut(*args):
        verify(*args)
        assert manager.held() and not manager.running()
        (root / "services.json").write_text(json.dumps(asdict(manager.observe()), default=str))
        os.kill(os.getpid(), signal.SIGKILL)

    with patch.object(space, "_verify_stopped", cut):
        session.rehearse_preparation(lab.plan(2))
    raise AssertionError("missed interruption")
