"""E1: a project created by Rust has a space but never needed its own gateway unit."""
import os
import platform
import plistlib
from pathlib import Path

import pytest

from bipinstall import bridgeconf, hermes, migrations, rustbridge


def setup(home: Path, monkeypatch, system: str, *, custom_start=False):
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.delenv("BIPAGENTS_RUST_AGENT", raising=False)
    monkeypatch.setattr(platform, "system", lambda: system)
    monkeypatch.setattr(migrations, "STATE", home / "migrations.json")
    monkeypatch.setattr(rustbridge, "cli", lambda _: None)
    doc = home / ".config/bipagents/bridge.toml"
    doc.parent.mkdir(parents=True)
    binary = home / "tools/custom-hermes"
    binary.parent.mkdir(parents=True)
    binary.touch(mode=0o700)
    text = f'bridge_key = "test"\n[hermes]\nbin = "{binary}"\nrust_agent = true\n'
    if custom_start:
        text += '[spaces]\nstart = "custom-start {agent}"\n'
    text += '[agents.hub]\nhermes_url = "http://127.0.0.1:8642/p/hub"\n'
    for port, name in enumerate(("existing", "voyage-lisbonne", "other"), 8660):
        space = home / "spaces" / name
        (space / "profiles" / name).mkdir(parents=True)
        text += (f'[agents.{name}]\nhermes_url = "http://127.0.0.1:{port}/p/{name}"\n'
                 f'space = "{space}"\nhermes_home = "{space}/profiles/{name}"\n')
    doc.write_text(text)
    commands = []
    runner = hermes.Runner()

    def run(args, **kw):
        assert not bridgeconf.rust_agent_enabled(doc)
        commands.append(args)
        return ""

    monkeypatch.setattr(runner, "run", run)
    monkeypatch.setattr(rustbridge, "restart", lambda _: commands.append(["restart"]))
    return doc, runner, commands


def unit(home, name, system):
    if system == "Darwin":
        return home / "Library/LaunchAgents" / f"io.github.bipagents.space.{name}.plist"
    return home / ".config/systemd/user" / f"bipagents-space-{name}.service"


@pytest.mark.parametrize("system", ["Linux", "Darwin"])
def test_rollback_starts_every_missing_project_gateway_preserving_existing_units(tmp_path, monkeypatch, system):
    doc, runner, commands = setup(tmp_path, monkeypatch, system)
    existing = unit(tmp_path, "existing", system)
    existing.parent.mkdir(parents=True)
    original = (plistlib.dumps({"Label": existing.stem, "ProgramArguments": ["/custom/hermes", "gateway", "run"]})
                if system == "Darwin" else b"[Service]\nExecStart=/custom/hermes gateway run\n")
    saved = existing.with_suffix(".plist.disabled-for-rust") if system == "Darwin" else existing
    saved.write_bytes(original)
    inode = saved.stat().st_ino
    result = migrations.rollback_rust_agent(runner, tmp_path, configure_search=False)
    assert "warnings" not in result, result
    assert not bridgeconf.rust_agent_enabled(doc)
    assert existing.read_bytes() == original and existing.stat().st_ino == inode
    assert not unit(tmp_path, "hub", system).exists()
    for name in ("voyage-lisbonne", "other"):
        path = unit(tmp_path, name, system)
        assert path.is_file(), f"{name} has no gateway after rollback"
        space = str(tmp_path / "spaces" / name)
        binary = str(tmp_path / "tools/custom-hermes")
        if system == "Darwin":
            props = plistlib.loads(path.read_bytes())
            assert props["Label"] == path.stem
            assert props["ProgramArguments"] == [binary, "gateway", "run"]
            assert props["WorkingDirectory"] == props["EnvironmentVariables"]["HERMES_HOME"] == space
            assert ["launchctl", "bootstrap", f"gui/{os.getuid()}", str(path)] in commands
        else:
            lines = path.read_text().splitlines()
            assert f"ExecStart={binary} gateway run" in lines
            assert f"WorkingDirectory={space}" in lines and f"Environment=HERMES_HOME={space}" in lines
            reload = commands.index(["systemctl", "--user", "daemon-reload"])
            assert reload < commands.index(["systemctl", "--user", "enable", "--now", path.name])
    assert commands[-1] == ["restart"]
    # Repeated rollback must not reconstruct a unit which an administrator has customized since.
    second = unit(tmp_path, "other", system)
    second.write_bytes(original)
    migrations.rollback_rust_agent(runner, tmp_path, configure_search=False)
    assert second.read_bytes() == original


@pytest.mark.parametrize("mode", ["custom", "unflipped", "dry", "coexist"])
def test_no_extra_gateways_outside_managed_rollback(tmp_path, monkeypatch, mode):
    doc, runner, commands = setup(tmp_path, monkeypatch, "Linux", custom_start=mode == "custom")
    if mode == "dry":
        runner.dry = True
        monkeypatch.setattr(runner, "run", lambda *a, **k: "")
    if mode == "unflipped":
        monkeypatch.setattr(bridgeconf, "set_rust_agent", lambda *a: False)
        monkeypatch.setattr(runner, "run", lambda args, **k: commands.append(args))
    if mode == "coexist":
        (doc.parent / "existing-hermes.json").write_text('{"preexisting":true}')
    migrations.rollback_rust_agent(runner, tmp_path, configure_search=False)
    assert not unit(tmp_path, "voyage-lisbonne", "Linux").exists()
    assert not any("enable" in args for args in commands)


def test_legacy_config_without_binary_uses_account_hermes(tmp_path, monkeypatch):
    doc, runner, _ = setup(tmp_path, monkeypatch, "Linux")
    doc.write_text("".join(line for line in doc.read_text().splitlines(True) if not line.startswith("bin = ")))
    binary = tmp_path / ".local/bin/hermes"
    binary.parent.mkdir(parents=True)
    binary.touch(mode=0o700)
    migrations.rollback_rust_agent(runner, tmp_path, configure_search=False)
    assert f"ExecStart={binary} gateway run" in unit(tmp_path, "other", "Linux").read_text().splitlines()


def test_mac_does_not_replace_admin_plist_with_disabled_copy(tmp_path, monkeypatch):
    _, runner, _ = setup(tmp_path, monkeypatch, "Darwin")
    existing = unit(tmp_path, "existing", "Darwin")
    existing.parent.mkdir(parents=True)
    saved = existing.with_suffix(".plist.disabled-for-rust")
    original = plistlib.dumps({"Label": existing.stem, "ProgramArguments": ["/custom/hermes", "gateway", "run"]})
    existing.write_bytes(original)
    saved.write_bytes(b"old")
    migrations.rollback_rust_agent(runner, tmp_path, configure_search=False)
    assert existing.read_bytes() == original
