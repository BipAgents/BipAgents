"""A fresh Rust agent and a migrated one use the same local image as sandbox_exec.rs."""
import sys

import pytest

from bipinstall import bridgeconf, drain, hermes, migrations, rustbridge, rust_sandbox, search, shared_images

IMAGE = shared_images.AGENT_SANDBOX
ENGINE = "/usr/bin/podman"


@pytest.mark.parametrize("coexist", [False, True])
def test_switch_prepares_the_image_before_starting_rust(tmp_path, monkeypatch, coexist, sandbox_podman):
    from bipinstall import existing
    monkeypatch.setattr(migrations, "STATE", tmp_path / "migrations.json")
    cfg = tmp_path / ".config/bipagents/bridge.toml"
    cfg.parent.mkdir(parents=True)
    cfg.write_text('[hermes]\nhome = "~/.hermes"\n')
    profile = tmp_path / ".hermes/config.yaml"
    profile.parent.mkdir()
    profile.write_text("model: {}\n")
    if coexist:
        (cfg.parent / existing.RECORD).write_text('{"preexisting":true,"profiles":["default"]}')
    monkeypatch.setattr(search, "ensure_local_search", lambda *a, **k: {"status": "ready"})
    monkeypatch.setattr(drain, "until_quiet", lambda **kw: "")
    monkeypatch.setattr(drain, "done", lambda: None)
    monkeypatch.setattr(rustbridge, "cli", lambda home: [sys.executable, "-c", ""])
    monkeypatch.setattr(migrations, "_stop_hermes_gateways", lambda *a: [])
    monkeypatch.setattr(migrations, "verify_rust_switch", lambda *a, **k: None)
    runner = hermes.Runner()
    at_start = []
    monkeypatch.setattr(rustbridge, "restart", lambda home: at_start.extend(runner.log))
    switch = migrations.switch_rust_keep_hermes if coexist else migrations.switch_to_rust_agent
    switch(runner, tmp_path)
    assert bridgeconf.rust_agent_enabled(cfg)
    assert profile.read_text() == "model: {}\n"
    assert any(IMAGE in step for step in at_start)
    assert [cmd[1] for cmd in sandbox_podman] == ["image", "pull", "run", "image", "tag", "image"]


def test_reuse_verified_local_image_without_registry_or_retag(tmp_path, sandbox_podman):
    runner = hermes.Runner()
    assert rust_sandbox.prepare(runner, tmp_path, ENGINE) is True
    assert sandbox_podman[1][-1] == shared_images.agent_sandbox_ref("ab123")
    assert [ENGINE, "tag", shared_images.agent_sandbox_ref("ab123"), IMAGE] in sandbox_podman
    sandbox_podman.clear()
    assert rust_sandbox.prepare(runner, tmp_path, ENGINE) is True
    assert [cmd[1] for cmd in sandbox_podman] == ["image", "run"]
    assert sandbox_podman[-1][-4] == IMAGE
    assert not list((tmp_path / ".local/share/bipagents").iterdir())


@pytest.mark.parametrize("failure", ["pull", "run", "tag", "workspace"])
@pytest.mark.parametrize("language", ["en", "fr"])
def test_failed_image_is_never_promised_or_replaced(tmp_path, monkeypatch, sandbox_podman, failure, language):
    monkeypatch.setenv("LC_ALL", language)
    real = rust_sandbox._run

    def fail(cmd, timeout):
        if cmd[1] == failure:
            return 125, "registry credentials must not appear in displayed messages"
        if failure == "workspace" and cmd[1] == "run":
            return 0, ""   # a false success without a working bind mount
        return real(cmd, timeout)

    monkeypatch.setattr(rust_sandbox, "_run", fail)
    said = []
    assert rust_sandbox.prepare(hermes.Runner(), tmp_path, ENGINE, say=said.append) is False
    assert ("directement sur ton compte" if language == "fr" else "directly under your account") in said[-1]
    assert "credentials" not in str(said)
    assert not any(cmd[1] == "tag" for cmd in sandbox_podman)


@pytest.mark.parametrize("cfg", ['cloud = true', '[hermes]\nexpert_unsandboxed = true', '[sandbox]\nisolate = "off"'])
def test_respects_offer_and_personal_choices(tmp_path, sandbox_podman, cfg):
    config = tmp_path / ".config/bipagents/bridge.toml"
    config.parent.mkdir(parents=True)
    config.write_text(cfg)
    assert rust_sandbox.prepare(hermes.Runner(), tmp_path, ENGINE) is None
    assert not sandbox_podman and config.read_text() == cfg


@pytest.mark.parametrize("language", ["fr", "en"])
def test_coexist_missing_image_preserves_workspace_and_retries_on_update(tmp_path, monkeypatch, sandbox_podman, language):
    monkeypatch.setenv("LC_ALL", language)
    real = rust_sandbox._run
    with monkeypatch.context() as offline:
        offline.setattr(rust_sandbox, "_run", lambda cmd, timeout: (125, "") if cmd[1] == "pull" else real(cmd, timeout))
        said = []
        # Installation and switch both prepare the image before writing coexist_hermes.
        assert rust_sandbox.prepare(hermes.Runner(), tmp_path, ENGINE, say=said.append, coexist=True) is False
        assert ("dossier de travail" if language == "fr" else "workspace") in said[-1]
        assert "bipagents update" in said[-1] and "terminal" in said[-1]
        assert "directly" not in said[-1] and "directement" not in said[-1]

    # An existing expert flag cannot enable host execution in side-by-side mode.
    config = tmp_path / ".config/bipagents/bridge.toml"
    config.parent.mkdir(parents=True)
    saved = "[hermes]\ncoexist_hermes = true\nexpert_unsandboxed = true\n"
    config.write_text(saved)
    assert rust_sandbox.prepare(hermes.Runner(), tmp_path, ENGINE) is True
    assert config.read_text() == saved
    assert any(cmd[1] == "tag" for cmd in sandbox_podman)


def test_preview_docker_non_rootless_and_unclaimed_offer_leave_store_alone(tmp_path, sandbox_podman, monkeypatch):
    assert rust_sandbox.prepare(hermes.Runner(dry=True), tmp_path, ENGINE) is None
    for engine in (None, "/usr/bin/docker"):
        assert rust_sandbox.prepare(hermes.Runner(), tmp_path, engine) is None
    monkeypatch.setenv("CONTAINER_HOST", "ssh://example.invalid")
    assert rust_sandbox.prepare(hermes.Runner(), tmp_path, ENGINE) is False
    monkeypatch.delenv("CONTAINER_HOST")
    monkeypatch.setattr("os.geteuid", lambda: 0)
    assert rust_sandbox.prepare(hermes.Runner(), tmp_path, ENGINE) is False
    marker = tmp_path / ".config/bipagents/setup.json"
    marker.parent.mkdir(parents=True)
    marker.write_text("{}")
    assert rust_sandbox.prepare(hermes.Runner(), tmp_path, ENGINE) is None
    assert not sandbox_podman


def test_unusable_existing_image_is_left_untouched(tmp_path, monkeypatch, sandbox_podman):
    runner = hermes.Runner()
    assert rust_sandbox.prepare(runner, tmp_path, ENGINE) is True
    sandbox_podman.clear()
    real = rust_sandbox._run
    monkeypatch.setattr(rust_sandbox, "_run", lambda cmd, timeout: (125, "offline") if cmd[1] == "run" else real(cmd, timeout))
    assert rust_sandbox.prepare(runner, tmp_path, ENGINE) is False
    assert sandbox_podman == [[ENGINE, "image", "exists", IMAGE]]


def test_source_archive_builds_the_project_image_before_exposing_the_default_name(tmp_path, monkeypatch, sandbox_podman):
    monkeypatch.setattr(shared_images, "tree_key", lambda folder: None)
    assert rust_sandbox.prepare(hermes.Runner(), tmp_path, ENGINE) is True
    assert [cmd[1] for cmd in sandbox_podman] == ["image", "build", "run", "image", "tag", "image"]
    assert sandbox_podman[1][-2:] == [str(shared_images.REPO / "sandbox/Containerfile"),
                                     str(shared_images.REPO / "sandbox")]
    assert [ENGINE, "tag", "local-build-id", IMAGE] in sandbox_podman


@pytest.mark.parametrize("location", ["", 'data_dir = "~/data"', '[outbox]\ndb_path = "~/data/custom.db"'])
def test_linked_expert_update_prepares_the_image_without_changing_preferences(tmp_path, sandbox_podman, location):
    config = tmp_path / ".config/bipagents/bridge.toml"
    config.parent.mkdir(parents=True)
    saved = location + '\n[hermes]\nexpert_unsandboxed = true\n[sandbox]\nisolate = "off"\n'
    config.write_text(saved)
    data = tmp_path / ("data" if location else ".local/share/hermes-bridge")
    data.mkdir(parents=True)
    link = data / "home-link"
    link.write_text("{")
    assert rust_sandbox.prepare(hermes.Runner(), tmp_path, ENGINE) is True
    assert any(cmd[1] == "tag" for cmd in sandbox_podman)
    link.unlink()
    assert rust_sandbox.prepare(hermes.Runner(), tmp_path, ENGINE) is None
    assert config.read_text() == saved
