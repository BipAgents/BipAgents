"""Install the Rust bridge's default sandbox in the same rootless store it will read."""
from __future__ import annotations

import os
import tempfile
import uuid
from pathlib import Path
from typing import Optional

from . import bridgeconf, hermes, migrations, shared_images
from .browser_refresh import run as _run

IMAGE = shared_images.AGENT_SANDBOX


def _check(engine: str, image: str, scratch: Path) -> bool:
    """Exercise Python and the private workspace mount with sandbox_exec.rs's restrictions."""
    workspace = scratch / "workspace"
    workspace.mkdir()
    name = "bipagents-sandbox-check-" + uuid.uuid4().hex
    cmd = [engine, "run", "--rm", "--pull=never", "--init", "--name", name,
           "--cap-drop=ALL", "--security-opt=no-new-privileges", "--pids-limit=256",
           "--tmpfs", "/tmp:rw,noexec,nosuid,size=256m", "--memory", "512m", "--network", "none",
           "-v", f"{workspace}:/workspace:rw,Z", "-w", "/workspace", image,
           "sh", "-c", """python3 -c 'from pathlib import Path; Path("check").write_text("ok")'"""]
    code, _ = _run(cmd, 60)
    if code == 124:
        _run([engine, "rm", "-f", name], 30)
    marker = workspace / "check"
    return (code == 0 and not marker.is_symlink() and marker.is_file()
            and marker.stat().st_size == 2 and marker.read_bytes() == b"ok")


def _provision(engine: str, home: Path) -> bool:
    # Never fetch or replace a tag the account (or its read-only shared store) already provides.
    code, _ = _run([engine, "image", "exists", IMAGE], 30)
    if code not in (0, 1):   # 125, for example, means Podman itself could not start
        return False
    root = home / ".local/share/bipagents"
    root.mkdir(mode=0o700, parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="sandbox-check-", dir=root) as tmp:
        scratch = Path(tmp)
        if code == 0:
            return _check(engine, IMAGE, scratch)
        # Like the offer's shared store, use the public build keyed by this checkout's sandbox/ tree.
        key = shared_images.tree_key("sandbox")
        if key:
            candidate = shared_images.agent_sandbox_ref(key)
            if _run([engine, "pull", "--quiet", candidate], 900)[0] != 0:
                return False
        else:
            # Source archives have no git tree id. Build only the project's sandbox context.
            iid = scratch / "iid"
            context = shared_images.REPO / "sandbox"
            if _run([engine, "build", "--iidfile", str(iid), "-f", str(context / "Containerfile"), str(context)], 900)[0]:
                return False
            candidate = iid.read_text().strip()
        if not candidate or not _check(engine, candidate, scratch):
            return False
        # A concurrent installer or a person may have provided an image in the meantime.
        if _run([engine, "image", "exists", IMAGE], 30)[0] != 1:
            return False
        return (_run([engine, "tag", candidate, IMAGE], 30)[0] == 0
                and _run([engine, "image", "exists", IMAGE], 30)[0] == 0)


def _linked(home: Path, doc: dict) -> bool:
    # Config::data_dir is the database's parent, including a custom outbox.
    db = doc.get("outbox", {}).get("db_path")
    path = os.path.expandvars(db or doc.get("data_dir", "~/.local/share/hermes-bridge"))
    root = home / path[2:] if path.startswith("~/") else Path(path).expanduser()
    try:
        ((root.parent if db else root) / "home-link").lstat()
    except FileNotFoundError:
        return False
    except OSError:
        pass  # Only definite absence permits skipping provisioning.
    return True


def prepare(runner: hermes.Runner, home: Path, engine: Optional[str], *, say=print, fresh=False,
            coexist=False) -> Optional[bool]:
    """True for a verified Podman default, False on failure, None for a preview or other settings."""
    if not engine or Path(engine).name != "podman" or migrations.is_offer_place(home):
        return None
    cfg = home / ".config/bipagents/bridge.toml"
    linked = False
    if cfg.is_file():
        try:
            doc = bridgeconf.tomllib.loads(cfg.read_text(encoding="utf-8"))
            # At install/switch the side-by-side flag isn't on disk yet. Subsequent
            # updates read it here. Expert host execution never applies in this mode.
            settings = doc.get("hermes", {})
            coexist = coexist or settings.get("coexist_hermes", False)
            linked = _linked(home, doc)
            expert = not coexist and settings.get("expert_unsandboxed")
            if not linked and (expert or doc.get("sandbox", {}).get("isolate") == "off"):
                return None
        except (OSError, ValueError, AttributeError, TypeError):
            return None
    runner.log.append(f"prepare and check {IMAGE} with {engine} in this account")
    if runner.dry:
        return None
    fr = migrations._prefers_french(home)
    say("Vérification de l’image du bac à sable de ce compte…" if fr else
        "Checking the sandbox image for this account…")
    try:
        # Never populate another account's store, a root-only store or a remote Podman connection.
        ok = (home.resolve() == Path.home().resolve() and os.geteuid() != 0
              and not os.getenv("CONTAINER_HOST") and not os.getenv("CONTAINER_CONNECTION")
              and _provision(engine, home))
    except (OSError, ValueError):
        ok = False
    if ok:
        say("L’image par défaut du bac à sable fonctionne dans ce compte." if fr else
            "The default sandbox image works in this account.")
    elif coexist or linked:
        say("Image indisponible. Sans espace isolé, tes agents gardent leur dossier de travail mais n’ont pas "
            "de terminal. Relance `bipagents update` pour récupérer l’image." if fr else
            "Image unavailable. Without an isolated space, your agents keep their workspace but have no terminal. "
            "Run `bipagents update` to try downloading the image again.")
    elif fresh:
        say("Bac à sable indisponible. Les nouveaux agents démarrent sans terminal, fichiers ni coffre." if fr else
            "Sandbox unavailable. New agents start without terminal, file tools or vault.")
    else:
        say("Bac à sable par défaut indisponible. Les profils locaux peuvent exécuter des commandes directement "
            "sur ton compte. Les profils qui exigent un conteneur gardent cette exigence." if fr else
            "Default sandbox unavailable. Local profiles may run commands directly under your account. "
            "Profiles that require a container still require one.")
    return ok
