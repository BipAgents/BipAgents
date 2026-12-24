"""« J'ai déjà Hermes » on Linux, test of 1/12 (passation-pro/briefs/test-hermes-existant-linux.md): BipAgents'
fixes in the person's own Hermes code, after Hermes updated itself (B1)."""
import json
import subprocess
from pathlib import Path

import pytest

import old_installer
from bipinstall import existing, hermes, update


def git(checkout: Path, *args: str) -> str:
    return subprocess.run(["git", "-C", str(checkout), *args], check=True, capture_output=True, text=True).stdout


@pytest.fixture
def account(tmp_path, monkeypatch):
    """A person's Hermes v0.23.1 (a git checkout) with two BipAgents fixes on it, put on by the installer: 0001 adds
    a file and calls it from run.py, 0030 changes tools/local.py (v0.23.5 took 0030 in as it was)."""
    home = tmp_path / "account"
    checkout = home / ".hermes" / "hermes-agent"
    (checkout / "tools").mkdir(parents=True)
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("HERMES_HOME", str(home / ".hermes"))
    monkeypatch.setenv("HERMES_INSTALL_DIR", str(checkout))
    lines = "".join(f"line {i}\n" for i in range(1, 30))
    (checkout / "run.py").write_text("import os\n" + lines + "def main():\n    return 1\n")
    (checkout / "tools" / "local.py").write_text(lines + "ENV = ['PATH']\n" + lines)
    git(checkout, "init", "-q")
    git(checkout, "add", ".")
    git(checkout, "-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", "v0.23.1")
    patches = tmp_path / "BipAgents" / "hermes" / "patches"
    patches.mkdir(parents=True)
    (checkout / "agent").mkdir()
    (checkout / "agent" / "closed_tools.py").write_text("CLOSED = ('terminal',)\n")
    (checkout / "run.py").write_text("import os\nfrom agent.closed_tools import CLOSED\n" + lines
                                     + "def main():\n    return 1\n")
    git(checkout, "add", "-N", "agent/closed_tools.py")
    (patches / "0001-closed-tools.patch").write_text(git(checkout, "diff"))
    git(checkout, "reset", "-q")
    git(checkout, "checkout", "--", ".")
    (checkout / "agent" / "closed_tools.py").unlink()
    (checkout / "agent").rmdir()
    (checkout / "tools" / "local.py").write_text(lines + "ENV = ['PATH', 'DISPLAY']\n" + lines)
    (patches / "0030-sandbox-env.patch").write_text(git(checkout, "diff"))
    git(checkout, "checkout", "--", ".")
    monkeypatch.setattr(update, "PATCHES", patches)
    applied: list = []
    assert hermes.apply_patches(hermes.Runner(), patches, applied=applied) == []
    record = home / ".config" / "bipagents" / existing.RECORD
    runner = hermes.Runner()
    monkeypatch.setattr(runner, "run", lambda args, **kw: runner.log.append(" ".join(args)) or "")
    old_installer.apply_changes(runner, [], record, "service", applied)
    return checkout, patches, record


def hermes_updates_itself(checkout: Path, patches: Path) -> None:
    """What `hermes update` did on 1/12 (vm15): our changes put aside (the file we added, untracked and in no way of
    the update, stays), v0.23.5 checked out (0030 in it as it was, run.py changed where 0001 changes it), and the
    changes put aside clash: not put back."""
    git(checkout, "stash", "push", "-q")
    git(checkout, "apply", str(patches / "0030-sandbox-env.patch"))
    run = (checkout / "run.py").read_text().replace("import os\n", "import os, sys\n")
    (checkout / "run.py").write_text(run)
    git(checkout, "-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qam", "v0.23.5")


def changed_code(checkout: Path) -> str:
    return git(checkout, "status", "--porcelain", "--untracked-files=all")


def uninstall(record: Path, monkeypatch) -> list:
    from bipinstall.uninstall import uninstall as run_uninstall
    (record.parent / "bridge.toml").write_text('bridge_key = "x"\nport = 9203\n')
    runner = hermes.Runner()
    real = runner.run
    # git for real (Hermes' code), the rest (systemctl, hermes config) only written down
    monkeypatch.setattr(runner, "run", lambda args, **kw: real(args, **kw) if args[0] == "git"
                        else runner.log.append(" ".join(args)) or "")
    return run_uninstall(runner, everything=False, home=Path.home(), system="linux", tailscale=None)


def test_uninstall_takes_the_fixes_off_hermes_as_they_went_on(account, monkeypatch):
    checkout, _, record = account
    assert "agent/closed_tools.py" in changed_code(checkout) and "tools/local.py" in changed_code(checkout)
    assert uninstall(record, monkeypatch) == []
    assert changed_code(checkout) == ""   # Hermes' own code, nothing else


def test_after_hermes_updated_itself_uninstall_deletes_none_of_its_code(account, monkeypatch):
    """B1: v0.23.5 has 0030 in its own code; its reverse « applies », and the uninstall of 1/12 took those lines out
    of Hermes. Only what is ours, still as we put it, comes out: the file 0001 added, left over by the update."""
    checkout, patches, record = account
    hermes_updates_itself(checkout, patches)
    left = (checkout / "agent" / "closed_tools.py")
    assert left.exists() and "?? agent/closed_tools.py" in changed_code(checkout)
    notes = uninstall(record, monkeypatch)
    assert changed_code(checkout) == ""   # nothing of Hermes' code changed, our leftover gone
    assert "DISPLAY" in (checkout / "tools" / "local.py").read_text()
    assert not (checkout / "agent").exists()
    assert len(notes) == 1 and "Hermes was updated without" in notes[0] and "1 leftover file(s)" in notes[0]


def test_code_changed_since_is_left_as_it_is_and_said(account, monkeypatch):
    """Not as we left it (the person changed a line our fix changed): nothing of Hermes' code is touched, and the
    person is told which files differ."""
    checkout, _, record = account
    local = checkout / "tools" / "local.py"
    local.write_text(local.read_text().replace("'DISPLAY'", "'DISPLAY', 'LANG'"))
    before = {p: (checkout / p).read_bytes() for p in ("run.py", "tools/local.py", "agent/closed_tools.py")}
    notes = uninstall(record, monkeypatch)
    assert {p: (checkout / p).read_bytes() for p in before} == before
    assert len(notes) == 1 and "fixes stay in Hermes' code" in notes[0] and "tools/local.py" in notes[0]


def test_a_patch_file_changed_by_a_later_bipagents_still_comes_off(account, monkeypatch):
    """What went on comes off: the copies kept at install, not the patch files a BipAgents update may have changed."""
    checkout, patches, record = account
    patch = patches / "0030-sandbox-env.patch"
    patch.write_text(patch.read_text().replace("'DISPLAY'", "'DISPLAY', 'XAUTHORITY'"))
    assert uninstall(record, monkeypatch) == []
    assert changed_code(checkout) == ""


def test_a_fix_hermes_took_in_is_not_counted_as_ours(account):
    """`bipagents hermes-update` takes our fixes off before Hermes' update: never one Hermes' code has as its own."""
    checkout, patches, _ = account
    hermes_updates_itself(checkout, patches)
    assert [p.name for p in update.applied_now()] == []


def test_after_hermes_updated_itself_the_leftovers_go_and_the_fixes_are_offered_again(account):
    """`bipagents update` / `hermes-update`: the install isn't left half-way (files of ours with nothing calling
    them, fixes counted as on that aren't); the fixes are offered again by `hermes-update --fixes-only`."""
    checkout, patches, record = account
    assert existing.settle_fixes(hermes.Runner(), record) is None   # all on, as they went on: nothing to settle
    hermes_updates_itself(checkout, patches)
    said = existing.settle_fixes(hermes.Runner(), record)
    assert said and "bipagents hermes-update --fixes-only" in said
    assert changed_code(checkout) == "" and json.loads(record.read_text())["patched"] == []
    assert [p.name for p in update.new_fixes(update.recorded_patches(), [], [], include_declined=False)] == \
        ["0001-closed-tools.patch", "0030-sandbox-env.patch"]
    assert existing.settle_fixes(hermes.Runner(), record) is None


# Hermes' config.yaml of a profile as `hermes profile create --clone` leaves it: its comments (2,144 lines on 1/12),
# a `platform_toolsets` block of flow lists closed by a comment, MCP servers only in comments.
HERMES_CONFIG = """# Hermes Agent configuration
model:
  default: glm-5.3-flash   # the model
  provider: custom
agent:
  max_turns: 90
# If not set, defaults are:
#   cli:           hermes-cli
platform_toolsets:
  cli: [hermes-cli]
  telegram: [hermes-telegram]
  # Plugin platforms (teams, google_chat, ...) need no row: they default to hermes-<platform> once loaded.

# =============================================================================
# MCP (Model Context Protocol) Servers
# =============================================================================
# mcp_servers:
#   time:
#     command: uvx
timezone: Europe/Paris
"""
BRIDGE_ENTRY = "mcp_servers:\n  bipagents:\n    url: http://127.0.0.1:9203/v1/agent-tools/mcp\n    timeout: 1800\n"


@pytest.fixture
def profiles(tmp_path, monkeypatch):
    """A person's Hermes with a second profile, both with Hermes' own config, BipAgents installed on it."""
    home = tmp_path / "account"
    hermes_home = home / ".hermes"
    (hermes_home / "profiles" / "cuisine").mkdir(parents=True)
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("HERMES_HOME", str(hermes_home))
    for folder in (hermes_home, hermes_home / "profiles" / "cuisine"):
        (folder / "config.yaml").write_text(HERMES_CONFIG)
        (folder / "config.yaml").chmod(0o664)
    record = home / ".config" / "bipagents" / existing.RECORD
    return hermes_home, record


def install(record: Path, monkeypatch) -> hermes.Runner:
    runner = hermes.Runner()
    monkeypatch.setattr(runner, "run", lambda args, **kw: runner.log.append(" ".join(args)) or "")
    shown = ["default", "cuisine"]
    old_installer.apply_changes(runner, [], record, "service", [], profiles=shown, clarify=old_installer.clarify_plan(shown))
    return runner


def test_the_agents_questions_are_one_line_of_each_shown_profile(profiles, monkeypatch):
    """G1: Hermes' API toolset leaves `clarify` out, so the app never showed the agent's questions; one line added
    to the profile's toolsets, the rest of its file as it was (not Hermes' `tools enable`, which writes a quarter of
    its defaults in)."""
    hermes_home, record = profiles
    runner = install(record, monkeypatch)
    added = HERMES_CONFIG.replace("once loaded.\n", "once loaded.\n  api_server: [hermes-api-server, clarify]\n")
    for folder in (hermes_home, hermes_home / "profiles" / "cuisine"):
        assert (folder / "config.yaml").read_text() == added
        assert (folder / "config.yaml").stat().st_mode & 0o777 == 0o664
    assert not [line for line in runner.log if "tools enable" in line]
    assert old_installer.clarify_plan(["default", "cuisine"]) == {}   # once


def test_uninstall_gives_the_config_back_byte_for_byte(profiles, monkeypatch):
    hermes_home, record = profiles
    install(record, monkeypatch)
    cuisine = hermes_home / "profiles" / "cuisine" / "config.yaml"
    cuisine.write_text(cuisine.read_text() + BRIDGE_ENTRY)   # what the bridge then writes (profile_files.rs)
    uninstall(record, monkeypatch)
    for folder in (hermes_home, hermes_home / "profiles" / "cuisine"):
        assert (folder / "config.yaml").read_text() == HERMES_CONFIG


def test_a_config_changed_since_keeps_its_comments(profiles, monkeypatch):
    """G8: changed since (Hermes' update migrated it, the person changed a setting), only what BipAgents added comes
    out, line by line: the uninstall of 1/12 wrote it whole, without a comment."""
    hermes_home, record = profiles
    install(record, monkeypatch)
    cuisine = hermes_home / "profiles" / "cuisine" / "config.yaml"
    cuisine.write_text(cuisine.read_text().replace("max_turns: 90", "max_turns: 60") + BRIDGE_ENTRY)
    uninstall(record, monkeypatch)
    assert cuisine.read_text() == HERMES_CONFIG.replace("max_turns: 90", "max_turns: 60")


def test_the_bridge_service_keeps_no_new_privileges_and_makes_podman_s_namespace_first(tmp_path):
    """G7 (test and review of 1/12): with NoNewPrivileges the setuid newuidmap can't map podman's ids, so whenever
    podman's pause process wasn't there the bridge's podman failed (« newuidmap: write to uid_map failed »). The
    service keeps NoNewPrivileges and makes the namespace before it starts, with one line of full privileges."""
    from bipinstall.ports import Ports
    from bipinstall.stack import PODMAN_NAMESPACE, Install, bridge_service, hermes_service, pocket_service
    inst = Install(repo=Path(__file__).resolve().parents[2], home=tmp_path, ports=Ports(9200), tailnet_name=None,
                   lan_address=None)
    bridge = bridge_service(inst, "linux")[2]
    assert "NoNewPrivileges=true" in bridge
    assert f"{PODMAN_NAMESPACE}\nExecStart=" in bridge
    assert PODMAN_NAMESPACE.startswith("ExecStartPre=+/bin/sh -c ") and "podman unshare true; exit 0'" in PODMAN_NAMESPACE
    gateway = hermes_service(inst, "linux", "/h/hermes", tmp_path / ".hermes")[2]
    assert "NoNewPrivileges" not in gateway   # its sandboxes are podman's, as with Hermes' own service
    assert "NoNewPrivileges=true" in pocket_service(inst, "linux", "fr")[2] and "ExecStartPre" not in pocket_service(
        inst, "linux", "fr")[2]


def test_installed_services_get_the_namespace_line_once(tmp_path):
    from bipinstall import migrations
    from bipinstall.stack import PODMAN_NAMESPACE
    units = tmp_path / ".config" / "systemd" / "user"
    units.mkdir(parents=True)
    old = "[Service]\nExecStart=/x/bipbridge serve\nUMask=0027\nNoNewPrivileges=true\n\n[Install]\n"
    (units / "bipagents-bridge.service").write_text(old)
    (units / "bipagents-hermes.service").write_text(old.replace("/x/bipbridge serve", "/h/hermes gateway run"))
    (units / "bipagents-pocket.service").write_text(old)
    runner = hermes.Runner()
    ran: list = []
    runner.run = lambda args, **kw: ran.append(args) or ""
    said = migrations.podman_units(runner, tmp_path)
    assert (units / "bipagents-bridge.service").read_text() == old.replace("ExecStart=", PODMAN_NAMESPACE + "\nExecStart=")
    assert "NoNewPrivileges" not in (units / "bipagents-hermes.service").read_text()
    assert (units / "bipagents-pocket.service").read_text() == old
    assert "2 service(s)" in said and ["systemctl", "--user", "daemon-reload"] in ran
    assert "already" in migrations.podman_units(runner, tmp_path)
    # a unit a first version of this change left without NoNewPrivileges gets it back
    (units / "bipagents-bridge.service").write_text(old.replace("NoNewPrivileges=true\n", ""))
    migrations.podman_units(runner, tmp_path)
    assert (units / "bipagents-bridge.service").read_text() == old.replace("ExecStart=", PODMAN_NAMESPACE + "\nExecStart=")
    assert "2026-12-01-podman-units" in migrations.BRIDGE_ONLY   # BipAgents' own service: on an existing Hermes too


def test_uninstall_takes_the_bipagents_command_out(account, monkeypatch):
    """G2's command goes with the rest (« Uninstalling BipAgents undoes all of this »); a `bipagents` of someone
    else's stays."""
    from bipinstall.upgrade import install_command
    _, _, record = account
    runner = hermes.Runner()
    command = install_command(runner)
    assert command.is_file()
    uninstall(record, monkeypatch)
    assert not command.exists()
    command.write_text("#!/bin/sh\necho mine\n")
    (record.parent).mkdir(parents=True, exist_ok=True)
    uninstall(record, monkeypatch)
    assert command.read_text() == "#!/bin/sh\necho mine\n"


# -- review of 1/12: a fix `bipagents hermes-update` put back with the 3-way merge of apply_fitting

def commit(checkout: Path, message: str) -> None:
    git(checkout, "-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qam", message)


def through_bipagents_hermes_update(checkout: Path, new_version) -> None:
    """What `bipagents hermes-update` does (update.main): ours taken off (applied_now), Hermes updated (`new_version`
    commits it), the fixes put back as apply_fitting puts them (plain, else 3-way), recorded."""
    for patch in reversed(update.applied_now()):
        git(checkout, "apply", "--reverse", str(patch))
    assert changed_code(checkout) == ""
    new_version()
    applied = [hermes.apply_fitting(hermes.Runner(), checkout, hermes.patch_variants(p)) for p in update.patches()]
    update.remember_patches([a for a in applied if a])


def test_a_fix_put_back_by_a_3way_merge_still_comes_off(account, monkeypatch):
    """A newer Hermes changed a line in the context of 0001: `bipagents hermes-update` puts it back by a 3-way merge;
    the uninstall replayed the fixes with a plain `git apply` only, didn't recognise them and left them all."""
    checkout, patches, record = account

    def v2():
        run = checkout / "run.py"
        run.write_text(run.read_text().replace("line 3\n", "line three\n", 1))
        commit(checkout, "v2")
    through_bipagents_hermes_update(checkout, v2)
    assert "M run.py" in changed_code(checkout)
    assert uninstall(record, monkeypatch) == []
    assert changed_code(checkout) == ""


def test_a_fix_partly_taken_in_by_hermes_still_comes_off(account, monkeypatch):
    """0040 changes run.py and tools/other.py; the newer Hermes took in its other.py half: put back by a 3-way merge
    (only run.py changes), then the uninstall."""
    checkout, patches, record = account
    for name in ("0030-sandbox-env.patch", "0001-closed-tools.patch"):
        git(checkout, "apply", "--reverse", str(patches / name))
    other = checkout / "tools" / "other.py"
    other.write_text("".join(f"other {i}\n" for i in range(1, 12)))
    git(checkout, "add", "tools/other.py")
    commit(checkout, "v0.23.1 (with other.py)")
    run = checkout / "run.py"
    run.write_text(run.read_text().replace("line 20\n", "line 20 (0040)\n"))
    other.write_text(other.read_text().replace("other 5\n", "other 5 (0040)\n"))
    (patches / "0040-two-files.patch").write_text(git(checkout, "diff"))
    git(checkout, "checkout", "--", ".")
    applied: list = []
    assert hermes.apply_patches(hermes.Runner(), patches, applied=applied) == []
    update.remember_patches(applied)

    def v0235():
        git(checkout, "apply", str(patches / "0030-sandbox-env.patch"))
        other.write_text(other.read_text().replace("other 5\n", "other 5 (0040)\n"))
        commit(checkout, "v0.23.5")
    through_bipagents_hermes_update(checkout, v0235)
    assert "M run.py" in changed_code(checkout)
    assert uninstall(record, monkeypatch) == []
    assert changed_code(checkout) == ""
