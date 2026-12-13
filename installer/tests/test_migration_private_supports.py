"""Synthetic fixture only. Two independent SQLite doubles, never a user flag."""
import hashlib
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
import test_migration_rehearsal as initial
import test_migration_spares as pool
from bipinstall import migration_inventory as inv
from bipinstall import migration_pause as pause
from bipinstall import migration_private_supports as private
from bipinstall import migration_restore as restore
from bipinstall import migration_snapshot as snap


class Authority:
    def __init__(self, path):
        self.path = path

    def provision(self):
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("CREATE TABLE anchor(account PRIMARY KEY, head)")
            db.execute("INSERT INTO anchor VALUES ('lab',?)", (hashlib.sha256(b"").digest(),))
            db.execute("CREATE TABLE permits(g PRIMARY KEY, statement, revoked DEFAULT 0)")
        self.path.chmod(0o600)

    def write(self, query, *args):
        with closing(sqlite3.connect(self.path.as_uri() + "?mode=rw", uri=True)) as db, db:
            db.execute(query, args)

    def approve(self, plan):
        self.write("INSERT INTO permits(g, statement) VALUES (?,?)",
                   plan.generation, private.statement(plan))

    def _review(self, db, account):
        head, = db.execute("SELECT head FROM anchor WHERE account=?", (account,)).fetchone()
        rows = db.execute("SELECT * FROM permits").fetchall()
        return private.Review(head, {g: stamp for g, stamp, _ in rows},
                              frozenset(g for g, _, revoked in rows if revoked))

    def review(self, account):
        with closing(sqlite3.connect(self.path.as_uri() + "?mode=ro", uri=True)) as db:
            db.execute("BEGIN")
            return self._review(db, account)

    def advance(self, account, expected, head):
        with closing(sqlite3.connect(self.path.as_uri() + "?mode=rw", uri=True)) as db, db:
            db.execute("BEGIN IMMEDIATE")
            if self._review(db, account) != expected:
                return False
            return db.execute("UPDATE anchor SET head=? WHERE account=?", (head, account)).rowcount == 1


class Lab:
    def __init__(self, root, home, *, paired=False, provision=True):
        self.root, self.home = root, home
        self.ledger = root / "proofs/ledger"
        self.owner = Authority(root / "issuer")
        self.reserve = Authority(root / "reserve-issuer") if paired else None
        self.route = private.Route(self.owner, self.reserve)
        if provision:
            home.chmod(0o700)
            self.ledger.parent.mkdir(mode=0o700)
            self.ledger.touch(mode=0o600)
            self.owner.provision()
            if paired:
                self.reserve.provision()

    def plan(self, g):
        profiles = self.root / {1: "private", 2: "second", 3: "third"}[g] / "copy"
        scratch = self.root / f"work-{g}"
        reserve = self.root / f"spares-{g}/copy" if self.reserve else None
        for directory in (scratch, profiles.parent, *((reserve.parent,) if reserve else ())):
            if not directory.exists():
                directory.mkdir(mode=0o700)
        return private.Plan("lab", g, self.home, self.ledger, scratch, profiles, reserve)

    def approve(self, g):
        plan = self.plan(g)
        self.owner.approve(plan)
        if self.reserve:
            self.reserve.approve(plan)
        return plan

    def events(self):
        return [json.loads(line) for line in self.ledger.read_bytes().splitlines()]


class PrivateTests(unittest.TestCase):
    candidate = pool.SpareTests.candidate
    row = pool.SpareTests.row
    write = pool.SpareTests.write

    def setUp(self):
        initial.RehearsalTests.setUp(self)
        self.lab = Lab(self.root, self.home)
        self.route, self.owner = self.lab.route, self.lab.owner
        self.first = self.lab.plan(1)

    def start(self):
        trial = self.route.capture(self.lab.approve(1), self.manager)
        self.manager.calls.clear()
        return trial

    def refused(self, fn, *args):
        with self.assertRaises(private.Refused) as exc:
            fn(*args)
        self.assertEqual(str(exc.exception), "private-copy-refused")

    def untouched(self):
        self.assertFalse(self.manager.calls)
        self.assertFalse(self.lab.events())
        for path in (self.first.scratch, self.first.profiles.parent):
            self.assertFalse(list(path.iterdir()))

    def test_rights_or_user_flag_are_not_authority(self):
        self.refused(private.Route, None)
        for route in (self.route, private.Route(True)):
            self.refused(route.capture, self.first, self.manager)
        self.untouched()

    def test_wrong_role_path_account_generation_or_origin(self):
        p = self.lab.approve(1)
        for plan in (replace(p, account="other"), replace(p, generation=True), replace(p, generation=2),
                     replace(p, scratch=p.profiles.parent, profiles=p.scratch / "copy"),
                     replace(p, profiles=p.profiles.parent / "other"), replace(p, home=self.root)):
            self.refused(self.route.capture, plan, self.manager)
        self.untouched()

    def test_scratch_replaced_even_with_private_mode(self):
        p = self.lab.approve(1)
        p.scratch.rename(self.root / "old")
        p.scratch.mkdir(mode=0o700)
        self.refused(self.route.capture, p, self.manager)
        self.untouched()

    def test_symlink_ancestor(self):
        p = self.lab.approve(1)
        saved = self.root / "old"
        p.profiles.parent.rename(saved)
        p.profiles.parent.symlink_to(saved)
        self.refused(self.route.capture, p, self.manager)
        self.untouched()

    def test_proof_file_replaced_or_linked(self):
        p = self.lab.approve(1)
        p.ledger.rename(self.root / "old")
        p.ledger.touch(mode=0o600)
        self.refused(self.route.capture, p, self.manager)
        os.link(p.ledger, self.root / "extra")
        self.refused(self.route.capture, p, self.manager)
        self.untouched()

    def test_proofs_inside_home_even_if_approved(self):
        p = replace(self.first, ledger=self.home / "nested/ledger")
        p.ledger.parent.mkdir(mode=0o700)
        p.ledger.touch(mode=0o600)
        self.owner.approve(p)
        self.refused(self.route.capture, p, self.manager)
        self.assertEqual(p.ledger.read_bytes(), b"")
        self.untouched()

    def test_nested_target_even_if_approved(self):
        p = replace(self.first, profiles=self.first.scratch / "nested/copy")
        p.profiles.parent.mkdir(mode=0o700)
        self.owner.approve(p)
        self.refused(self.route.capture, p, self.manager)
        self.assertFalse(self.manager.calls or self.lab.events())

    def test_dirty_scratch_kept(self):
        p = self.lab.approve(1)
        marker = p.scratch / ".snapshot"
        marker.write_bytes(b"old")
        self.refused(self.route.capture, p, self.manager)
        self.assertFalse(self.manager.calls or self.lab.events())
        self.assertEqual(marker.read_bytes(), b"old")

    def test_wal_late_attachment_old_note_and_historical_revocation(self):
        trial = self.start()
        p = self.lab.approve(2)
        old_note = self.first.profiles / self.note.relative_to(self.home)
        self.note.rename(self.root / "withdrawn")
        late = self.upload.with_name("late")
        late.write_bytes(b"late")
        with closing(sqlite3.connect(self.named)) as writer:
            writer.execute("UPDATE messages SET content='latest'")
            writer.commit()
            self.assertFalse(trial.catchup(p).activation_allowed)
        self.assertEqual(old_note.read_text(), "before")
        self.assertFalse((p.profiles / self.note.relative_to(self.home)).exists())
        self.assertEqual((p.profiles / late.relative_to(self.home)).read_bytes(), b"late")
        uri = (p.profiles / self.named.relative_to(self.home)).as_uri() + "?immutable=1"
        with closing(sqlite3.connect(uri, uri=True)) as db:
            self.assertEqual(db.execute("SELECT content FROM messages").fetchall(), [("latest",)])
        self.assertEqual([e[:2] for e in self.lab.events() if e[1] != "allocated"],
                         [[1, "pending"], [1, "paused"], [1, "sealed"],
                          [2, "pending"], [2, "paused"], [2, "sealed"]])
        self.assertTrue((p.scratch / ".snapshot").is_dir())
        self.assertTrue((p.scratch / "pause-v1").is_file())
        self.assertTrue((p.profiles.parent / ".restore").is_dir())
        self.home.rename(self.root / "offline")
        self.refused(self.route.reverify, self.first)
        self.assertFalse(self.route.reverify(p).activation_allowed)
        self.owner.write("UPDATE permits SET revoked=1 WHERE g=2")
        self.refused(self.route.reverify, p)
        self.assertEqual(old_note.read_text(), "before")

    def test_noop_rotates_and_tracks_unused_candidate(self):
        trial = self.start()
        p = self.lab.approve(2)
        self.assertFalse(trial.catchup(p).activation_allowed)
        self.assertFalse(p.profiles.exists())
        self.refused(self.route.reverify, self.first)
        self.assertEqual(self.lab.events()[-1][2][0][0][0], str(self.first.profiles))
        self.note.write_text("changed")
        self.assertFalse(trial.catchup(self.lab.approve(3)).activation_allowed)
        p.profiles.parent.rename(self.root / "unused")
        self.refused(self.route.reverify, self.lab.plan(3))

    def test_unapproved_candidate_keeps_previous_receipt(self):
        trial = self.start()
        p = self.lab.plan(2)
        before = self.lab.ledger.read_bytes()
        self.refused(trial.catchup, p)
        self.assertEqual(self.lab.ledger.read_bytes(), before)
        self.assertFalse(self.manager.calls or list(p.scratch.iterdir()))
        self.assertFalse(self.route.reverify(self.first).activation_allowed)

    def test_lost_old_attestation_blocks_next_capture_and_read(self):
        trial = self.start()
        self.note.write_text("changed")
        p = self.lab.approve(2)
        trial.catchup(p)
        self.manager.calls.clear()
        self.owner.write("UPDATE permits SET statement=NULL WHERE g=1")
        self.refused(self.route.reverify, p)
        self.refused(trial.catchup, self.lab.approve(3))
        self.assertFalse(self.manager.calls)

    def test_ledger_rollback_deleted_history_or_corruption(self):
        trial = self.start()
        old = self.lab.ledger.read_bytes()
        p = self.lab.approve(2)
        trial.catchup(p)
        for data in (old, b"", b"bad", old.splitlines(keepends=True)[1]):
            self.lab.ledger.write_bytes(data)
            self.refused(self.route.reverify, p)
            self.refused(self.route.reverify, self.first)
            self.refused(self.route.capture, self.first, self.manager)

    def test_revocation_at_last_stop_precedes_snapshot(self):
        def revoke(action, names):
            if action == "stop" and not self.manager.running():
                self.owner.write("UPDATE permits SET statement=NULL")
            return True

        self.manager.after = revoke
        self.refused(self.route.capture, self.lab.approve(1), self.manager)
        self.assertTrue(self.manager.held())
        self.assertFalse((self.first.scratch / ".snapshot").exists())
        self.assertEqual(self.lab.events()[-1][1], "paused")
        self.manager.calls.clear()
        self.refused(self.route.recover_pause, self.first, self.manager)
        self.assertFalse(self.manager.calls)

    def test_revocation_at_release_precedes_g1_staging(self):
        def revoke(action, names):
            if action == "release":
                self.owner.write("UPDATE permits SET revoked=1")
            return True

        self.manager.after = revoke
        self.refused(self.route.capture, self.lab.approve(1), self.manager)
        self.assertFalse(list(self.first.profiles.parent.iterdir()))
        self.assertTrue((self.first.scratch / ".snapshot").is_dir())
        self.refused(self.route.reverify, self.first)

    def test_staged_copy_retained_if_protection_lost_before_publication(self):
        publish = restore._publish

        def revoke(*args):
            self.owner.write("UPDATE permits SET statement=NULL")
            publish(*args)

        with patch.object(restore, "_publish", revoke):
            self.refused(self.route.capture, self.lab.approve(1), self.manager)
        self.assertFalse(self.first.profiles.exists())
        self.assertTrue((self.first.profiles.parent / ".restore/tree" /
                         self.note.relative_to(self.home)).is_file())
        self.refused(self.route.reverify, self.first)

    def test_lost_witness_cas_before_any_copy(self):
        with patch.object(self.owner, "advance", return_value=False):
            self.refused(self.route.capture, self.lab.approve(1), self.manager)
        self.assertFalse(self.manager.calls)
        self.assertEqual(self.lab.events()[-1][1], "pending")
        self.refused(self.route.capture, self.first, self.manager)
        self.refused(self.route.reverify, self.first)

    def test_moved_old_copy_blocks_even_new_valid_proof(self):
        trial = self.start()
        self.note.write_text("changed")
        p = self.lab.approve(2)
        trial.catchup(p)
        self.first.profiles.rename(self.root / "elsewhere")
        self.refused(self.route.reverify, p)

    def test_moved_snapshot_blocks_catchup_before_suspension(self):
        trial = self.start()
        (self.first.scratch / ".snapshot").rename(self.root / "elsewhere")
        self.refused(trial.catchup, self.lab.approve(2))
        self.assertFalse(self.manager.calls)
        self.assertEqual(self.lab.events()[-1][1], "sealed")

    def test_interruption_and_replaced_record_do_not_authorize_recovery(self):
        self.manager.before = lambda action, names: action != "stop"
        self.refused(self.route.capture, self.lab.approve(1), self.manager)
        record = self.first.scratch / "pause-v1"
        saved = self.root / "saved"
        record.rename(saved)
        record.write_bytes(saved.read_bytes())
        record.chmod(0o600)
        self.manager.calls.clear()
        self.refused(self.route.recover_pause, self.first, self.manager)
        self.assertFalse(self.manager.calls)
        self.assertTrue(self.manager.held())

    def test_generic_recovery_cannot_bypass_private_witness(self):
        self.manager.before = lambda action, names: action != "stop"
        self.refused(self.route.capture, self.lab.approve(1), self.manager)
        self.manager.calls.clear()
        with self.assertRaises(pause.PauseError):
            pause.recover_pause(self.home, self.first.scratch, self.manager)
        self.assertFalse(self.manager.calls)
        self.route.recover_pause(self.first, self.manager)
        self.assertFalse(self.manager.held())
        self.refused(self.route.recover_pause, self.first, self.manager)
        self.refused(self.route.reverify, self.first)

    def test_g2_revocation_at_release_no_seal(self):
        trial = self.start()
        self.note.write_text("changed")
        p = self.lab.approve(2)

        def revoke(action, _):
            if action == "release":
                self.owner.write("UPDATE permits SET revoked=1 WHERE g=2")
            return True

        self.manager.after = revoke
        self.refused(trial.catchup, p)
        self.assertTrue(p.profiles.exists())
        self.assertEqual(self.lab.events()[-1][1], "allocated")
        self.refused(self.route.reverify, self.first)
        self.refused(self.route.reverify, p)
        self.refused(self.route.recover_pause, p, self.manager)

    def test_failed_first_anchor_after_seal_never_certifies(self):
        advance = self.owner.advance

        def fail(*args):
            if self.lab.events()[-1][1] == "sealed":
                return False
            return advance(*args)

        with patch.object(self.owner, "advance", fail):
            self.refused(self.route.capture, self.lab.approve(1), self.manager)
        self.assertTrue(self.first.profiles.exists())
        self.refused(self.route.reverify, self.first)
        self.refused(self.route.capture, self.lab.approve(2), self.manager)

    def test_no_ordinary_admission_of_ambiguous_candidate(self):
        self.pool = self.cfg.with_name("spare-agents.json")
        self.write(self.candidate())
        self.refused(self.route.capture, self.lab.approve(1), self.manager)
        self.assertFalse(self.manager.calls)
        self.assertFalse(self.first.profiles.exists())
        self.assertFalse(inv.inventory(self.home).activation_allowed)

    def paired(self):
        self.cfg.write_text("cloud = true\n" + self.cfg.read_text())
        self.pool = self.cfg.with_name("spare-agents.json")
        self.write(self.candidate())
        self.lab.reserve = Authority(self.root / "other-authority")
        self.lab.reserve.provision()
        self.route = private.Route(self.owner, self.lab.reserve)
        return self.lab.plan(1)

    def test_pair_requires_independent_attestations_before_pause(self):
        plan = self.paired()
        self.owner.approve(plan)
        self.refused(private.Route, self.owner, self.owner)
        self.refused(self.route.preserve, plan, self.manager)
        self.untouched()
        self.assertFalse(list(plan.reserves.parent.iterdir()))

    def test_pair_cold_read_requires_both_witnesses(self):
        plan = self.paired()
        self.lab.approve(1)
        self.assertFalse(self.route.preserve(plan, self.manager).activation_allowed)
        self.assertEqual([names for verb, names in self.manager.calls if verb == "hold"],
                         [tuple(sorted(self.manager.units))])
        self.assertEqual((plan.profiles / self.note.relative_to(self.home)).read_text(), "before")
        env = self.profile.parent / pool.ONE / ".env"
        self.assertEqual((plan.reserves / env.relative_to(self.home)).read_bytes(), env.read_bytes())
        self.assertFalse((plan.profiles / env.relative_to(self.home)).exists())
        self.assertFalse(inv.inventory(self.home).sources)
        self.home.rename(self.root / "offline")
        self.assertFalse(self.route.reverify(plan).activation_allowed)
        self.lab.reserve.write("UPDATE permits SET revoked=1")
        self.refused(self.route.reverify, plan)

    def test_pair_lost_second_anchor_no_half_read(self):
        plan = self.paired()
        self.lab.approve(1)
        advance = self.lab.reserve.advance

        def fail(*args):
            return False if self.lab.events()[-1][1] == "sealed" else advance(*args)

        with patch.object(self.lab.reserve, "advance", fail):
            self.refused(self.route.preserve, plan, self.manager)
        self.assertTrue(plan.profiles.exists() and plan.reserves.exists())
        self.refused(self.route.reverify, plan)
        self.refused(private.Route(self.owner).reverify, plan)

    def test_pair_interruption_after_first_publish_keeps_both_paths_registered(self):
        plan = self.paired()
        self.lab.approve(1)
        publish = restore._publish

        def revoke(*args):
            publish(*args)
            self.lab.reserve.write("UPDATE permits SET statement=NULL")

        with patch.object(restore, "_publish", revoke):
            self.refused(self.route.preserve, plan, self.manager)
        self.assertTrue(plan.profiles.exists() and self.manager.held())
        self.assertFalse(list(plan.reserves.parent.iterdir()))
        self.assertIn(str(plan.reserves), self.lab.events()[0][2][-1])
        self.manager.calls.clear()
        self.refused(self.route.recover_pause, plan, self.manager)
        self.assertFalse(self.manager.calls)

    def child(self, action, code):
        result = subprocess.run([sys.executable, "-IB", "-W", "error", "-c",
                                 "import sys; sys.path[:0]=['.', 'tests']; from pathlib import Path; "
                                 "from test_migration_private_supports import worker; "
                                 "worker(Path(sys.argv[1]), sys.argv[2])", str(self.root), action],
                                cwd=Path(__file__).resolve().parents[1], capture_output=True, timeout=20)
        self.assertEqual(result.returncode, code, result.stderr)
        self.assertFalse(result.stdout or result.stderr)

    def crash(self, action):
        self.lab.approve(1)
        p = self.lab.approve(2)
        self.child(action, -signal.SIGKILL)
        self.refused(self.route.reverify, self.first)
        self.refused(self.route.reverify, p)
        self.assertEqual(self.lab.events()[-1][:2], [2, "allocated"])
        return p

    def test_replaced_stage_after_interruption_blocks_recovery(self):
        plan = self.crash("before-publish")
        stage = plan.profiles.parent / ".restore/tree"
        stage.rename(self.root / "elsewhere")
        stage.mkdir(mode=0o700)
        self.child("recover", 41)

    def test_interrupted_tree_symlink_blocks_recovery(self):
        plan = self.crash("before-publish")
        (plan.profiles.parent / ".restore/tree/intruder").symlink_to(self.home)
        self.child("recover", 41)

    def test_swapped_snapshot_before_first_file_does_not_write_outside(self):
        outside = self.root / "elsewhere"
        outside.mkdir(mode=0o700)
        write = snap._write

        def swap(path, data):
            root = self.first.scratch / ".snapshot"
            root.rename(self.root / "retained")
            root.symlink_to(outside)
            (outside / path.relative_to(root)).parent.mkdir(mode=0o700, parents=True)
            write(path, data)

        with patch.object(snap, "_write", swap):
            self.refused(self.route.capture, self.lab.approve(1), self.manager)
        self.assertTrue((self.first.scratch / ".snapshot").is_symlink())
        self.assertFalse(any(f.is_file() for f in outside.rglob("*")))

    def test_sigkill_after_transfer_then_recovery_and_fresh_g3(self):
        p = self.crash("before-publish")
        staged = p.profiles.parent / ".restore/tree"
        before = fixtures.fingerprint(staged)
        self.assertTrue(before)
        self.assertFalse(p.profiles.exists())
        self.child("recover", 0)
        self.assertEqual(self.lab.events()[-1][:2], [2, "recovered"])
        self.assertEqual(before, fixtures.fingerprint(staged))
        self.refused(self.route.reverify, p)
        self.child("recover", 41)
        fresh = self.lab.approve(3)
        self.route.capture(fresh, self.manager)
        self.assertFalse(self.route.reverify(fresh).activation_allowed)
        self.owner.write("UPDATE permits SET statement=NULL WHERE g=2")
        self.refused(self.route.reverify, fresh)

    def test_sigkill_after_publication_lost_old_approval_blocks_recovery(self):
        p = self.crash("after-publish")
        self.assertTrue(p.profiles.exists())
        self.owner.write("UPDATE permits SET statement=NULL WHERE g=1")
        self.child("recover", 41)
        self.assertTrue(p.profiles.exists())
        self.refused(self.route.capture, self.lab.approve(3), self.manager)

    def test_sigkill_during_restart_recovers_only_remaining_services(self):
        self.crash("start")
        self.child("recover", 0)
        self.assertEqual(self.lab.events()[-1][:2], [2, "recovered"])

    def test_sigkill_after_release_replay_denied(self):
        self.crash("release")
        self.child("recover", 41)

    def test_sigkill_after_seal_allows_only_current_cold_read(self):
        self.lab.approve(1)
        p = self.lab.approve(2)
        self.child("sealed", -signal.SIGKILL)
        self.home.rename(self.root / "offline")
        self.refused(self.route.reverify, self.first)
        self.assertFalse(self.route.reverify(p).activation_allowed)


def worker(root, action):
    home = root / "private-home"
    lab = Lab(root, home, provision=False)
    manager = services.Manager(home)
    state = root / "services.json"
    if action == "recover":
        saved = json.loads(state.read_text())
        manager.revision = saved["revision"]
        manager.units = {name: pause.Unit(**unit) for name, unit in saved["units"].items()}
        remaining = services.ACTIVE - manager.running()
        try:
            lab.route.recover_pause(lab.plan(2), manager)
        except private.Refused:
            assert not manager.calls
            sys.exit(41)
        assert not manager.held() and manager.running() == services.ACTIVE
        assert sorted(manager.targets("start")) == sorted(remaining)
        assert not manager.targets("stop")
        return

    def cut():
        state.write_text(json.dumps(asdict(manager.observe()), default=str))
        os.kill(os.getpid(), signal.SIGKILL)

    def after(verb, names):
        if verb == action:
            cut()
        return True

    trial = lab.route.capture(lab.plan(1), manager)
    (home / ".hermes/profiles/private-agent/memories/USER.md").write_text("late")
    publish = restore._publish

    def interrupt(*args):
        if action == "before-publish":
            cut()
        publish(*args)
        if action == "after-publish":
            cut()

    manager.after = after
    with patch.object(restore, "_publish", interrupt):
        trial.catchup(lab.plan(2))
    if action == "sealed":
        cut()
    raise AssertionError("missed interruption")
