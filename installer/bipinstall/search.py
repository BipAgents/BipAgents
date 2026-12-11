"""Local per-server web search service (`bipagents-search.service`), backed by stripped 1-process SearXNG (AGPL-3.0).

One loopback-only instance (`127.0.0.1:8888`) serves all places on an offer server, or the local
place on a self-hosted install.

Measured diet on Hetzner cx23 (2026-12-10, pinned `2026.12.6+410179429`):
- BEFORE (`use_default_settings: true`, 359 engines, Granian 3 processes):
  89.0 MB idle -> 97.6-108.2 MB (5 concurrent) -> 117.8 MB (300 queries)
- AFTER (`use_default_settings: false`, 5 engines only, JSON-only, UI 404, 1 Python process,
  `PYTHONOPTIMIZE=2`, `MALLOC_ARENA_MAX=2`):
  52.2 MB idle -> 63.4 MB (5 concurrent, 5/5 OK) -> 63.5 MB (100 FR+EN queries, 99/100 non-empty,
  median 0.58 s), 1 PID, zero query logs, `/`, `/preferences`, and `format=html` return HTTP 404.

Auto-update & rollback:
- The pinned digest lives in `installer/bipinstall/searxng-pin.json` (updated at each release by
  `scripts/update-searxng-pin.py` only after FR + EN verification passes; on failure the previous
  pin is kept).
- Normal place updates (`upgrade.py`) call `follow_pinned_searxng`, which updates the container
  and automatically rolls back to the previous digest if FR + EN health checks fail.
"""
from __future__ import annotations

import argparse
import json
import os
import platform
import secrets
import shutil
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Callable, Dict, Iterable, List, Optional, Tuple

PIN_FILE = Path(__file__).resolve().with_name("searxng-pin.json")
SEARXNG_LICENSE = "AGPL-3.0"
DEFAULT_REPOSITORY = "docker.io/searxng/searxng"

# 5 lean engines: 4 general web engines + Wikipedia (FR & EN).
# Never `google_cse` (which borrows a third-party site's public CSE ID, e.g. blackle.com).
SEARXNG_ENGINES = (
    ("google", "google", "go"),
    ("yahoo", "yahoo", "yh"),
    ("bing", "bing", "bi"),
    ("duckduckgo", "duckduckgo", "ddg"),
    ("wikipedia", "wikipedia", "wp"),
)

# Smoke queries (neutral public facts, FR + EN) used by release update & battery checks.
SMOKE_QUERIES: Tuple[Tuple[str, str], ...] = (
    ("fr-FR", "Tour Eiffel histoire Paris"),
    ("en-US", "Python asyncio documentation"),
)

DEFAULT_HOST = "127.0.0.1"
DEFAULT_PORT = 8888
DEFAULT_MEMORY_MAX = "160M"
SERVICE_NAME = "bipagents-search.service"
CONTAINER_NAME = "bipagents-searxng"
SYSTEM_INSTALL_DIR = Path("/etc/bipagents/search")
SYSTEM_UNIT_PATH = Path("/etc/systemd/system") / SERVICE_NAME

# Embedded 1-process Flask/Werkzeug runner (replaces Granian master + resource tracker + worker):
# blocks every non-JSON / visual UI route with HTTP 404 and silences access logs completely.
SINGLE_PROCESS_RUNNER = (
    "import logging, sys\n"
    "if '/usr/local/searxng' not in sys.path:\n"
    "    sys.path.insert(0, '/usr/local/searxng')\n"
    "logging.getLogger('werkzeug').setLevel(logging.ERROR)\n"
    "logging.getLogger('searx.botdetection').setLevel(logging.CRITICAL)\n"
    "from flask import abort, request\n"
    "from werkzeug.serving import make_server\n"
    "from searx.webapp import app\n"
    "@app.before_request\n"
    "def _json_api_only():\n"
    "    if request.path == '/healthz':\n"
    "        return None\n"
    "    if request.path != '/search' or request.args.get('format') != 'json':\n"
    "        abort(404)\n"
    "make_server('0.0.0.0', 8080, app, threaded=True).serve_forever()\n"
)

# Optional websurfx constants kept for residential self-hosted users if desired.
WEBSURFX_REPO = "https://github.com/neon-mmd/websurfx.git"
WEBSURFX_COMMIT = "171c6d614056712ddb2a3edd5199c23341300e2a"
WEBSURFX_LICENSE = "AGPL-3.0"
DEFAULT_ENGINES = ("DuckDuckGo", "Bing", "Brave", "Qwant", "Mojeek", "Wikipedia", "Startpage", "Yahoo")
ALL_KNOWN_ENGINES = (
    "DuckDuckGo", "Searx", "Brave", "Startpage", "LibreX", "Mojeek",
    "Bing", "Qwant", "Wikipedia", "Yahoo", "SepiaSearch",
)


def load_searxng_pin(pin_path: Path = PIN_FILE) -> Dict[str, str]:
    """Load the pinned SearXNG image metadata from `searxng-pin.json`."""
    data = json.loads(pin_path.read_text(encoding="utf-8"))
    digest = str(data.get("digest", "")).strip()
    if not digest.startswith("sha256:") or len(digest) != 71:
        raise ValueError(f"invalid searxng digest in {pin_path}: {digest!r}")
    repo = str(data.get("repository", DEFAULT_REPOSITORY)).strip() or DEFAULT_REPOSITORY
    return {
        "repository": repo,
        "tag": str(data.get("tag", "latest")).strip() or "latest",
        "digest": digest,
        "image": f"{repo}@{digest}",
        "version": str(data.get("version", "")).strip(),
        "license": str(data.get("license", SEARXNG_LICENSE)).strip() or SEARXNG_LICENSE,
        "updated_at": str(data.get("updated_at", "")).strip(),
    }


def save_searxng_pin(
    *,
    digest: str,
    version: str = "",
    repository: str = DEFAULT_REPOSITORY,
    tag: str = "latest",
    pin_path: Path = PIN_FILE,
) -> Dict[str, str]:
    """Atomically write the verified SearXNG digest pin."""
    if not digest.startswith("sha256:") or len(digest) != 71:
        raise ValueError(f"refused invalid sha256 digest: {digest!r}")
    payload = {
        "repository": repository,
        "tag": tag,
        "digest": digest,
        "version": version,
        "license": SEARXNG_LICENSE,
        "updated_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    }
    tmp = pin_path.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    os.replace(tmp, pin_path)
    return load_searxng_pin(pin_path)


_PIN_BOOT = load_searxng_pin()
SEARXNG_DIGEST = _PIN_BOOT["digest"]
SEARXNG_IMAGE = _PIN_BOOT["image"]
SEARXNG_VERSION = _PIN_BOOT["version"]


def _check_loopback_and_port(host: str, port: int) -> None:
    if host not in ("127.0.0.1", "::1", "localhost"):
        raise ValueError(f"refused non-loopback bind host for local search: {host!r}")
    if not (1024 <= int(port) <= 65535):
        raise ValueError(f"invalid local search port: {port!r}")


def render_searxng_settings(
    *,
    secret_key: Optional[str] = None,
    default_lang: str = "fr-FR",
    safe_search: int = 1,
    pin: Optional[Dict[str, str]] = None,
) -> str:
    """Render minimal stripped SearXNG `settings.yml` (`use_default_settings: false`, 5 engines, JSON-only).

    Cuts all visual UI, themes, image proxy, autocomplete, extra categories (images/videos/maps/music),
    limiter/botdetection, Valkey/Redis, metrics, plugins, and the other ~354 unused engines.
    """
    info = pin or load_searxng_pin()
    key = secret_key or secrets.token_hex(32)
    engine_blocks = []
    for name, eng, shortcut in SEARXNG_ENGINES:
        engine_blocks.append(
            f"  - name: {name}\n"
            f"    engine: {eng}\n"
            f"    shortcut: {shortcut}\n"
            "    categories: [general]"
        )
    engines_yaml = "\n".join(engine_blocks)
    return (
        f"# Generated by BipAgents installer (SearXNG pinned {info['version'] or info['digest'][:19]}, {SEARXNG_LICENSE})\n"
        "use_default_settings: false\n\n"
        "general:\n"
        "  debug: false\n"
        '  instance_name: "BipAgents Local Search"\n'
        "  privacypolicy_url: false\n"
        "  donation_url: false\n"
        '  contact_url: "https://bipagents.com"\n'
        "  enable_metrics: false\n"
        '  open_metrics: ""\n\n'
        "brand:\n"
        '  new_issue_url: ""\n'
        '  docs_url: ""\n'
        '  public_instances: ""\n'
        '  wiki_url: ""\n'
        '  issue_url: ""\n\n'
        "search:\n"
        f"  safe_search: {max(0, min(int(safe_search), 2))}\n"
        '  autocomplete: ""\n'
        "  autocomplete_min: 4\n"
        '  favicon_resolver: ""\n'
        f'  default_lang: "{default_lang}"\n'
        "  ban_time_on_fail: 5\n"
        "  max_ban_time_on_fail: 120\n"
        "  suspended_times:\n"
        "    SearxEngineAccessDenied: 300\n"
        "    SearxEngineCaptcha: 300\n"
        "    SearxEngineTooManyRequests: 300\n"
        "    cf_SearxEngineCaptcha: 600\n"
        "    cf_SearxEngineAccessDenied: 600\n"
        "    recaptcha_SearxEngineCaptcha: 600\n"
        "  formats:\n"
        "    - json\n\n"
        "server:\n"
        "  port: 8080\n"
        '  bind_address: "0.0.0.0"\n'
        "  base_url: false\n"
        "  limiter: false\n"
        "  public_instance: false\n"
        f'  secret_key: "{key}"\n'
        "  image_proxy: false\n"
        '  http_protocol_version: "1.0"\n'
        '  method: "GET"\n'
        "  default_http_headers: {}\n\n"
        "valkey:\n"
        "  url: false\n\n"
        "ui:\n"
        '  static_path: ""\n'
        '  templates_path: ""\n'
        "  default_theme: simple\n"
        '  default_locale: "fr"\n'
        "  query_in_title: false\n"
        "  infinite_scroll: false\n"
        "  center_alignment: false\n"
        '  cache_url: ""\n'
        "  search_on_category_select: false\n"
        "  hotkeys: default\n"
        "  url_formatting: pretty\n"
        "  static_use_hash: false\n"
        "  results_on_new_tab: false\n"
        "  theme_args:\n"
        "    simple_style: auto\n\n"
        "preferences:\n"
        "  lock: []\n\n"
        "outgoing:\n"
        "  request_timeout: 5.0\n"
        "  max_request_timeout: 10.0\n"
        '  useragent_suffix: ""\n'
        "  pool_connections: 16\n"
        "  pool_maxsize: 6\n"
        "  enable_http2: true\n\n"
        "plugins: {}\n\n"
        "categories_as_tabs:\n"
        '  general: ""\n\n'
        "doi_resolvers: {}\n"
        'default_doi_resolver: ""\n\n'
        "engines:\n"
        f"{engines_yaml}\n"
    )


def searxng_run_argv(
    *,
    settings_path: Path,
    runner_path: Path,
    image: Optional[str] = None,
    host: str = DEFAULT_HOST,
    port: int = DEFAULT_PORT,
    memory_max: str = DEFAULT_MEMORY_MAX,
    runtime: str = "/usr/bin/podman",
    container_name: str = CONTAINER_NAME,
    detach: bool = False,
) -> List[str]:
    """Build the hardened 1-process Podman command for stripped JSON-only SearXNG."""
    _check_loopback_and_port(host, port)
    img = image or load_searxng_pin()["image"]
    argv = [runtime, "run"]
    argv.append("-d" if detach else "--rm")
    argv.extend([
        "--name", container_name,
        "-p", f"{host}:{int(port)}:8080",
        "--memory", memory_max.lower(),
        "--pids-limit", "32",
        "--read-only",
        "--tmpfs", "/tmp:size=32m",
        "-e", "SEARXNG_SETTINGS_PATH=/etc/searxng/settings.yml",
        "-e", "PYTHONOPTIMIZE=2",
        "-e", "PYTHONDONTWRITEBYTECODE=1",
        "-e", "MALLOC_ARENA_MAX=2",
        "-e", "MALLOC_TRIM_THRESHOLD_=65536",
        "-v", f"{settings_path}:/etc/searxng/settings.yml:ro,Z",
        "-v", f"{runner_path}:/etc/searxng/run_json_only.py:ro,Z",
        "--entrypoint", "/usr/local/searxng/.venv/bin/python",
        img,
        "/etc/searxng/run_json_only.py",
    ])
    return argv


def render_searxng_systemd_unit(
    *,
    settings_path: Path,
    runner_path: Optional[Path] = None,
    host: str = DEFAULT_HOST,
    port: int = DEFAULT_PORT,
    memory_max: str = DEFAULT_MEMORY_MAX,
    image: Optional[str] = None,
    runtime: str = "/usr/bin/podman",
    system_service: bool = True,
) -> str:
    """Render a hardened Podman systemd unit running 1-process JSON-only SearXNG (~52 MB idle, loopback-only)."""
    _check_loopback_and_port(host, port)
    rpath = runner_path or settings_path.with_name("run_json_only.py")
    info = load_searxng_pin()
    img = image or info["image"]
    exec_start = " ".join(
        searxng_run_argv(
            settings_path=settings_path,
            runner_path=rpath,
            image=img,
            host=host,
            port=port,
            memory_max=memory_max,
            runtime=runtime,
            detach=False,
        )
    )
    lines = [
        "[Unit]",
        f"Description=BipAgents local web search (SearXNG {info['version'] or info['digest'][:19]}, 1-process JSON)",
        "After=network-online.target",
        "Wants=network-online.target",
        "",
        "[Service]",
        "Type=simple",
        f"ExecStartPre=-{runtime} rm -f {CONTAINER_NAME}",
        f"ExecStart={exec_start}",
        f"ExecStop=-{runtime} stop -t 5 {CONTAINER_NAME}",
        "Restart=on-failure",
        "RestartSec=5",
        f"MemoryMax={memory_max}",
        "StandardOutput=null",
        "StandardError=journal",
        "",
        "[Install]",
        "WantedBy=multi-user.target" if system_service else "WantedBy=default.target",
        "",
    ]
    return "\n".join(lines)


def write_searxng_layout(
    install_dir: Path,
    *,
    secret_key: Optional[str] = None,
    default_lang: str = "fr-FR",
    pin: Optional[Dict[str, str]] = None,
) -> Tuple[Path, Path]:
    """Write `<install_dir>/settings.yml` and `<install_dir>/run_json_only.py`.

    The parent directory is `0700` (private to root / the owning user on multi-seat servers), while
    both bind-mounted files are `0644` so the unprivileged `searxng` user (UID 977) inside both
    rootful and rootless Podman containers can read them.
    """
    install_dir.mkdir(parents=True, exist_ok=True)
    os.chmod(install_dir, 0o700)
    settings_path = install_dir / "settings.yml"
    settings_path.write_text(
        render_searxng_settings(secret_key=secret_key, default_lang=default_lang, pin=pin),
        encoding="utf-8",
    )
    os.chmod(settings_path, 0o644)
    runner_path = install_dir / "run_json_only.py"
    runner_path.write_text(SINGLE_PROCESS_RUNNER, encoding="utf-8")
    os.chmod(runner_path, 0o644)
    return settings_path, runner_path


def fetch_latest_searxng_digest(
    *,
    repository: str = "searxng/searxng",
    tag: str = "latest",
    timeout: float = 15.0,
) -> str:
    """Fetch the current published multi-arch manifest digest from Docker Hub Registry v2 (stdlib only)."""
    token_url = (
        "https://auth.docker.io/token?"
        + urllib.parse.urlencode({"service": "registry.docker.io", "scope": f"repository:{repository}:pull"})
    )
    with urllib.request.urlopen(token_url, timeout=timeout) as resp:
        tok = json.loads(resp.read().decode("utf-8")).get("token", "")
    if not tok:
        raise RuntimeError("Docker Hub token endpoint returned no token")
    manifest_url = f"https://registry-1.docker.io/v2/{repository}/manifests/{tag}"
    accept = ", ".join([
        "application/vnd.oci.image.index.v1+json",
        "application/vnd.docker.distribution.manifest.list.v2+json",
        "application/vnd.docker.distribution.manifest.v2+json",
    ])
    req = urllib.request.Request(
        manifest_url,
        method="HEAD",
        headers={"Authorization": f"Bearer {tok}", "Accept": accept},
    )
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        digest = (resp.headers.get("Docker-Content-Digest") or "").strip()
    if not digest.startswith("sha256:") or len(digest) != 71:
        raise RuntimeError(f"unexpected Docker-Content-Digest: {digest!r}")
    return digest


def verify_searxng_endpoint(
    base_url: str,
    *,
    queries: Iterable[Tuple[str, str]] = SMOKE_QUERIES,
    timeout: float = 15.0,
    check_ui_blocked: bool = True,
) -> Dict[str, object]:
    """Verify a running SearXNG instance returns non-empty FR & EN JSON results and blocks HTML UI routes."""
    base = base_url.rstrip("/")
    with urllib.request.urlopen(f"{base}/healthz", timeout=5.0) as r:
        if r.status != 200:
            raise RuntimeError(f"/healthz returned HTTP {r.status}")

    if check_ui_blocked:
        for blocked in ("/", "/search?q=test&format=html"):
            try:
                with urllib.request.urlopen(f"{base}{blocked}", timeout=5.0) as r:
                    raise RuntimeError(f"visual route {blocked} unexpectedly returned HTTP {r.status}")
            except urllib.error.HTTPError as err:
                if err.code not in (400, 403, 404):
                    raise RuntimeError(f"visual route {blocked} returned unexpected HTTP {err.code}") from err

    checked: List[Dict[str, object]] = []
    for lang, query in queries:
        url = f"{base}/search?" + urllib.parse.urlencode({"q": query, "format": "json", "language": lang})
        t0 = time.monotonic()
        with urllib.request.urlopen(url, timeout=timeout) as r:
            if r.status != 200:
                raise RuntimeError(f"search ({lang}) returned HTTP {r.status}")
            payload = json.loads(r.read().decode("utf-8"))
        dt = round(time.monotonic() - t0, 2)
        results = payload.get("results") or []
        valid = [row for row in results if row.get("title") and row.get("url")]
        if not valid:
            raise RuntimeError(
                f"search ({lang}, {query!r}) returned 0 usable results "
                f"(unresponsive={payload.get('unresponsive_engines')})"
            )
        engines = sorted({e for row in valid for e in (row.get("engines") or [])})
        checked.append({"lang": lang, "query": query, "hits": len(valid), "seconds": dt, "engines": engines})
    return {"ok": True, "checks": checked}


def wait_searxng_ready(base_url: str, *, deadline_seconds: float = 25.0) -> None:
    """Poll `/healthz` until SearXNG responds 200 or deadline expires."""
    base = base_url.rstrip("/")
    end = time.monotonic() + deadline_seconds
    last_err: Optional[Exception] = None
    while time.monotonic() < end:
        try:
            with urllib.request.urlopen(f"{base}/healthz", timeout=2.0) as r:
                if r.status == 200:
                    return
        except Exception as exc:
            last_err = exc
        time.sleep(0.5)
    raise RuntimeError(f"SearXNG did not become ready at {base} within {deadline_seconds:.0f}s ({last_err})")


def ensure_searxng_service(
    *,
    install_dir: Path,
    unit_path: Path,
    host: str = DEFAULT_HOST,
    port: int = DEFAULT_PORT,
    memory_max: str = DEFAULT_MEMORY_MAX,
    system_service: bool = False,
    pin_path: Path = PIN_FILE,
    runtime: Optional[str] = None,
    run_cmd: Optional[Callable[[List[str]], subprocess.CompletedProcess]] = None,
    verifier: Optional[Callable[[str], Dict[str, object]]] = None,
) -> Dict[str, object]:
    """Install or update `bipagents-search.service` to the pinned digest, rolling back if FR+EN check fails."""
    rt = runtime or shutil.which("podman") or "/usr/bin/podman"
    exec_cmd = run_cmd or (lambda argv: subprocess.run(argv, check=True, capture_output=True, text=True))
    verify = verifier or verify_searxng_endpoint
    pin = load_searxng_pin(pin_path)
    target_image = pin["image"]
    base_url = f"http://{host}:{int(port)}"

    prev_unit = unit_path.read_text(encoding="utf-8") if unit_path.exists() else None
    prev_settings = (install_dir / "settings.yml").read_text(encoding="utf-8") if (install_dir / "settings.yml").exists() else None
    prev_runner = (install_dir / "run_json_only.py").read_text(encoding="utf-8") if (install_dir / "run_json_only.py").exists() else None

    if prev_unit and target_image in prev_unit and "run_json_only.py" in prev_unit:
        # Also ensure settings.yml has no removed engines (e.g. legacy `google_cse`) and runner is current
        if (
            prev_settings
            and "google_cse" not in prev_settings
            and "google cse" not in prev_settings
            and prev_runner == SINGLE_PROCESS_RUNNER
        ):
            try:
                verify(base_url)
                return {"status": "unchanged", "image": target_image, "version": pin["version"]}
            except Exception:
                pass  # unhealthy: proceed to refresh/restart

    exec_cmd([rt, "pull", target_image])
    settings_path, runner_path = write_searxng_layout(install_dir, pin=pin)
    unit_path.parent.mkdir(parents=True, exist_ok=True)
    unit_text = render_searxng_systemd_unit(
        settings_path=settings_path,
        runner_path=runner_path,
        host=host,
        port=port,
        memory_max=memory_max,
        image=target_image,
        runtime=rt,
        system_service=system_service,
    )
    unit_path.write_text(unit_text, encoding="utf-8")
    ctl = ["systemctl"] if system_service else ["systemctl", "--user"]
    exec_cmd(ctl + ["daemon-reload"])
    exec_cmd(ctl + ["enable", "--now", SERVICE_NAME])
    exec_cmd(ctl + ["restart", SERVICE_NAME])

    try:
        if verifier is None:
            wait_searxng_ready(base_url, deadline_seconds=25.0)
        result = verify(base_url)
        return {"status": "updated", "image": target_image, "version": pin["version"], "verify": result}
    except Exception as exc:
        # Automatic rollback to previous working unit & settings!
        if prev_unit is not None:
            unit_path.write_text(prev_unit, encoding="utf-8")
            if prev_settings is not None:
                (install_dir / "settings.yml").write_text(prev_settings, encoding="utf-8")
            if prev_runner is not None:
                (install_dir / "run_json_only.py").write_text(prev_runner, encoding="utf-8")
            exec_cmd(ctl + ["daemon-reload"])
            exec_cmd(ctl + ["restart", SERVICE_NAME])
            return {"status": "rolled_back", "image": target_image, "error": str(exc)}
        # Fresh install failed: do not leave a crash-looping unit behind.
        try:
            exec_cmd(ctl + ["disable", "--now", SERVICE_NAME])
        except Exception:
            pass
        try:
            unit_path.unlink(missing_ok=True)
            exec_cmd(ctl + ["daemon-reload"])
        except Exception:
            pass
        raise


def _endpoint_healthy(base_url: str, timeout: float = 2.0) -> bool:
    try:
        with urllib.request.urlopen(f"{base_url.rstrip('/')}/healthz", timeout=timeout) as r:
            return r.status == 200
    except Exception:
        return False


def probe_runtime(
    runtime: Optional[str] = None,
    *,
    system_service: bool = False,
    run_cmd: Optional[Callable[[List[str]], subprocess.CompletedProcess]] = None,
) -> Tuple[Optional[str], Optional[str]]:
    """Verify Podman and systemd are available and usable for this user/root.

    Returns `(runtime_path, None)` on success, or `(None, reason)` on clean degradation.
    """
    rt = runtime or shutil.which("podman")
    if not rt or not Path(rt).exists():
        return None, "Podman is not installed"

    def _run(argv: List[str]) -> subprocess.CompletedProcess:
        if run_cmd is not None:
            return run_cmd(argv)
        return subprocess.run(argv, check=False, capture_output=True, text=True, timeout=10)

    try:
        info = _run([rt, "info", "--format", "{{.Host.OCIRuntime.Name}}"])
        if info.returncode != 0:
            err = (info.stderr or info.stdout or f"exit {info.returncode}").strip().splitlines()
            detail = err[-1][:160] if err else f"exit {info.returncode}"
            return None, f"Podman cannot run here ({detail})"
    except Exception as exc:
        return None, f"Podman check failed ({exc})"

    ctl = ["systemctl", "is-system-running"] if system_service else ["systemctl", "--user", "show-environment"]
    try:
        sc = _run(ctl)
        # `systemctl is-system-running` exits 1 for "degraded" which is still usable; only fail if unreachable.
        if not system_service and sc.returncode != 0:
            err = (sc.stderr or sc.stdout or f"exit {sc.returncode}").strip().splitlines()
            detail = err[-1][:160] if err else f"exit {sc.returncode}"
            return None, f"systemd user session is unavailable ({detail})"
        if system_service and sc.returncode != 0 and (sc.stdout or "").strip() not in ("running", "degraded", "starting"):
            detail = (sc.stderr or sc.stdout or f"exit {sc.returncode}").strip()[:160]
            return None, f"systemd is unavailable ({detail})"
    except FileNotFoundError:
        return None, "systemctl is not installed"
    except Exception as exc:
        return None, f"systemd check failed ({exc})"

    return rt, None


def ensure_local_search(
    home: Path,
    *,
    system_service: Optional[bool] = None,
    dry: bool = False,
    runner: Any = None,
    say: Callable[[str], None] = print,
    host: str = DEFAULT_HOST,
    port: int = DEFAULT_PORT,
    memory_max: str = DEFAULT_MEMORY_MAX,
    system_unit: Path = SYSTEM_UNIT_PATH,
    system_install_dir: Path = SYSTEM_INSTALL_DIR,
    pin_path: Path = PIN_FILE,
    runtime: Optional[str] = None,
    run_cmd: Optional[Callable[[List[str]], subprocess.CompletedProcess]] = None,
    verifier: Optional[Callable[[str], Dict[str, object]]] = None,
    health_check: Optional[Callable[[str], bool]] = None,
    probe: Optional[Callable[..., Tuple[Optional[str], Optional[str]]]] = None,
    system_os: Optional[str] = None,
) -> Dict[str, object]:
    """Install or update local SearXNG search cleanly across all 3 cases:

    1. Offer server (root / `--system`): one system-wide `bipagents-search.service` shared by all places;
    2. Self-hosted or place without a system service: one user-level `bipagents-search.service` via rootless Podman;
    3. Home install without Podman / broken rootless Podman / non-Linux: degrades gracefully with a clear message.
    """
    os_name = system_os or platform.system()
    if os_name != "Linux":
        msg = (
            "Local web search (SearXNG) runs on Linux with Podman; on this OS, configure a search API key "
            "(BRAVE_API_KEY, TAVILY_API_KEY, etc.) in your agent profile if you use web_search."
        )
        say(msg)
        return {"status": "skipped", "reason": "non_linux", "message": msg}

    is_system = (os.geteuid() == 0) if system_service is None else system_service
    base_url = f"http://{host}:{int(port)}"
    check_health = health_check or _endpoint_healthy
    user_unit = home / ".config" / "systemd" / "user" / SERVICE_NAME

    # Multi-seat offer server: if root already installed the shared server-wide service, places reuse it!
    if not is_system:
        if system_unit.exists():
            if check_health(base_url):
                msg = f"Using server-wide local search (SearXNG at {base_url})."
                say(msg)
                return {"status": "shared_system", "url": base_url, "message": msg}
            msg = (
                f"Server-wide local search unit ({system_unit}) is installed but not answering at {base_url} yet; "
                "leaving it to the server administrator (run `sudo bipagents search ensure --system`)."
            )
            say(msg)
            return {"status": "shared_system_unhealthy", "url": base_url, "message": msg}
        if not user_unit.exists() and check_health(base_url):
            msg = f"Local search already running at {base_url}; keeping existing service."
            say(msg)
            return {"status": "external_ready", "url": base_url, "message": msg}

    is_dry = dry or bool(getattr(runner, "dry", False))
    install_dir = system_install_dir if is_system else (home / ".local" / "share" / "bipagents" / "search")
    unit_path = system_unit if is_system else user_unit

    if is_dry:
        pin = load_searxng_pin(pin_path)
        rt = runtime or shutil.which("podman") or "/usr/bin/podman"
        ctl = "systemctl" if is_system else "systemctl --user"
        if runner is not None and hasattr(runner, "log"):
            runner.log.append(f"{rt} pull {pin['image']}")
            runner.log.append(f"write {install_dir / 'settings.yml'} (5 engines, JSON-only)")
            runner.log.append(f"write {unit_path}")
            runner.log.append(f"{ctl} enable --now {SERVICE_NAME}")
        msg = f"Would install local search (SearXNG {pin['version'] or pin['digest'][:19]}) at {base_url}."
        say(msg)
        return {"status": "dry_run", "image": pin["image"], "unit": str(unit_path), "message": msg}

    probe_fn = probe or probe_runtime
    rt, reason = probe_fn(runtime, system_service=is_system, run_cmd=run_cmd)
    if not rt:
        msg = (
            f"Local web search (SearXNG) was not started: {reason}. "
            "Install and enable Podman (with subuid/subgid for rootless use) and run `bipagents search ensure`, "
            "or set a search API key (BRAVE_API_KEY, TAVILY_API_KEY, etc.) in your agent profile."
        )
        say(msg)
        return {"status": "skipped", "reason": "podman_unavailable", "detail": reason or "", "message": msg}

    try:
        res = ensure_searxng_service(
            install_dir=install_dir,
            unit_path=unit_path,
            host=host,
            port=port,
            memory_max=memory_max,
            system_service=is_system,
            pin_path=pin_path,
            runtime=rt,
            run_cmd=run_cmd,
            verifier=verifier,
        )
    except Exception as exc:
        detail = str(exc)
        if isinstance(exc, subprocess.CalledProcessError):
            stderr_lines = (exc.stderr or "").strip().splitlines()
            if stderr_lines:
                detail = f"{detail} ({stderr_lines[-1][:160]})"
        msg = (
            f"Local web search (SearXNG) could not start ({detail}). "
            "Agents still work; fix Podman/network and run `bipagents search ensure`, "
            "or configure a search API key in your agent profile."
        )
        say(msg)
        return {"status": "failed", "error": detail, "message": msg}

    status = res.get("status")
    if status == "updated":
        scope = "server-wide" if is_system else "local"
        msg = f"Local search ({scope} SearXNG {res.get('version') or res.get('image')}) ready and verified (FR/EN)."
        say(msg)
        res["message"] = msg
    elif status == "rolled_back":
        msg = f"Local search update failed verification ({res.get('error')}): kept previous working version."
        say(msg)
        res["message"] = msg
    elif status == "unchanged":
        res["message"] = f"Local search (SearXNG {res.get('version') or res.get('image')}) already up to date."
    return res


USER_SEARCH_KEY_ENVS: Tuple[str, ...] = (
    "TAVILY_API_KEY",
    "PERPLEXITY_API_KEY",
    "EXA_API_KEY",
    "PARALLEL_API_KEY",
    "KEENABLE_API_KEY",
    "FIRECRAWL_API_KEY",
    "FIRECRAWL_API_URL",
    "BRAVE_SEARCH_API_KEY",
    "BRAVE_API_KEY",
)


def _is_preexisting_hermes(home: Path) -> bool:
    """True if this account was installed over the person's own Hermes (hands off)."""
    record = home / ".config" / "bipagents" / "hermes.json"
    try:
        return bool(json.loads(record.read_text(encoding="utf-8")).get("preexisting"))
    except (OSError, ValueError):
        return False


def _managed_hermes_profile_dirs(home: Path) -> List[Path]:
    """Return every managed Hermes profile folder (hub, profiles/*, spaces) for `home`."""
    dirs: List[Path] = []
    seen: set = set()

    def _add(p: Path) -> None:
        try:
            key = str(p.resolve())
        except OSError:
            key = str(p)
        if key not in seen and p.is_dir():
            seen.add(key)
            dirs.append(p)

    hub = home / ".hermes"
    cfg_toml = home / ".config" / "bipagents" / "bridge.toml"
    if cfg_toml.is_file():
        try:
            import tomllib
            doc = tomllib.loads(cfg_toml.read_text(encoding="utf-8"))
            h_home = (doc.get("hermes") or {}).get("home")
            if isinstance(h_home, str) and h_home.strip():
                hub = Path(os.path.expanduser(h_home.strip()))
            agents = doc.get("agents")
            if isinstance(agents, dict):
                for a in agents.values():
                    if isinstance(a, dict) and isinstance(a.get("space"), str) and a["space"].strip():
                        _add(Path(os.path.expanduser(a["space"].strip())))
        except Exception:
            pass
    _add(hub)
    profiles = hub / "profiles"
    if profiles.is_dir():
        for child in sorted(profiles.iterdir()):
            if child.is_dir() and not child.name.startswith("."):
                _add(child)
    return dirs


def configure_hermes_local_search(
    home: Path,
    *,
    host: str = DEFAULT_HOST,
    port: int = DEFAULT_PORT,
    dry: bool = False,
    runner: Any = None,
) -> int:
    """Configure every managed Hermes profile to use local SearXNG with zero keyless fallback.

    - Writes `web.keyless_fallback: false` and `web.keyless_rescue: false` in `config.yaml` so Hermes NEVER falls
      back to anonymous third-party services (`_KEYLESS_RING` / `keyless_mcp`: Exa, Parallel, Firecrawl, Keenable).
    - Sets `SEARXNG_URL=http://<host>:<port>` in `.env` ONLY when the profile has no user search API key
      (`USER_SEARCH_KEY_ENVS`), no custom `SEARXNG_URL`, and no explicit `web.backend` / `web.search_backend`.
    - If a user added their own search key (e.g. `BRAVE_SEARCH_API_KEY`) alongside our default loopback `SEARXNG_URL`,
      removes the auto-written loopback `SEARXNG_URL` so the person's own choice wins.
    - Never touches a preexisting personal Hermes (`hermes.json` `preexisting: true`).
    """
    _check_loopback_and_port(host, port)
    if _is_preexisting_hermes(home):
        return 0
    import yaml

    target_url = f"http://{host}:{int(port)}"
    default_loopback = f"http://{DEFAULT_HOST}:{DEFAULT_PORT}"
    updated = 0

    for folder in _managed_hermes_profile_dirs(home):
        cfg_path = folder / "config.yaml"
        if not cfg_path.is_file():
            continue
        changed = False
        explicit_backend = False
        try:
            raw_yaml = cfg_path.read_text(encoding="utf-8")
            doc = yaml.safe_load(raw_yaml)
            if doc is None:
                doc = {}
            if isinstance(doc, dict):
                web = doc.get("web")
                if not isinstance(web, dict):
                    web = {}
                    doc["web"] = web
                if web.get("backend") or web.get("search_backend"):
                    explicit_backend = True
                if web.get("keyless_fallback") is not False or web.get("keyless_rescue") is not False:
                    web["keyless_fallback"] = False
                    web["keyless_rescue"] = False
                    changed = True
                    if runner is not None and hasattr(runner, "log"):
                        runner.log.append(f"write {cfg_path} (web.keyless_fallback=false, web.keyless_rescue=false)")
                    if not dry:
                        tmp = cfg_path.with_suffix(".yaml.tmp")
                        tmp.write_text(yaml.safe_dump(doc, sort_keys=False), encoding="utf-8")
                        os.chmod(tmp, 0o600)
                        os.replace(tmp, cfg_path)
        except Exception:
            pass

        env_path = folder / ".env"
        raw_env = env_path.read_text(encoding="utf-8") if env_path.is_file() else ""
        has_user_key = False
        existing_searxng = ""
        for line in raw_env.splitlines():
            t = line.strip()
            if not t or t.startswith("#"):
                continue
            body = t[7:].strip() if t.startswith("export ") else t
            if "=" not in body:
                continue
            k, v = body.split("=", 1)
            key = k.strip()
            val = v.strip().strip('"').strip("'").strip()
            if not val:
                continue
            if key in USER_SEARCH_KEY_ENVS:
                has_user_key = True
            elif key == "SEARXNG_URL":
                existing_searxng = val

        is_auto_loopback = existing_searxng.rstrip("/") in (default_loopback, target_url.rstrip("/"))
        new_env: Optional[str] = None
        if has_user_key or explicit_backend:
            if is_auto_loopback:
                kept = [
                    ln for ln in raw_env.splitlines()
                    if not (ln.strip()[7:].strip() if ln.strip().startswith("export ") else ln.strip()).startswith("SEARXNG_URL=")
                ]
                new_env = ("\n".join(kept) + "\n") if kept else ""
        elif not existing_searxng:
            kept = [
                ln for ln in raw_env.splitlines()
                if not (ln.strip()[7:].strip() if ln.strip().startswith("export ") else ln.strip()).startswith("SEARXNG_URL=")
            ]
            kept.append(f"SEARXNG_URL={target_url}")
            new_env = "\n".join(kept) + "\n"

        if new_env is not None and new_env != raw_env:
            changed = True
            if runner is not None and hasattr(runner, "log"):
                action = "unset SEARXNG_URL" if (has_user_key or explicit_backend) else f"SEARXNG_URL={target_url}"
                runner.log.append(f"write {env_path} ({action})")
            if not dry:
                tmp = env_path.with_name(".env.tmp")
                fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
                with os.fdopen(fd, "w", encoding="utf-8") as fh:
                    fh.write(new_env)
                os.chmod(tmp, 0o600)
                os.replace(tmp, env_path)

        if changed:
            updated += 1
    return updated


def follow_pinned_searxng(home: Path, say: Callable[[str], None] = print) -> Optional[str]:
    """Called by normal place updates (`upgrade.py`): installs or updates SearXNG and keeps Hermes aligned."""
    res = ensure_local_search(home, system_service=False, say=say)
    if res.get("status") in ("updated", "rolled_back", "skipped", "failed"):
        return str(res.get("message") or "")
    return None


def main(argv: Optional[List[str]] = None) -> int:
    """CLI entry point: `python3 -m bipinstall.search ensure [--system] [--dry-run] [--strict]`."""
    parser = argparse.ArgumentParser(prog="bipagents search", description="Manage local SearXNG web search.")
    sub = parser.add_subparsers(dest="cmd", required=True)
    p_ens = sub.add_parser("ensure", help="Install or update local SearXNG (1-process JSON-only, pinned digest).")
    p_ens.add_argument("--system", action="store_true", help="Install/update the server-wide systemd unit (root).")
    p_ens.add_argument("--user", action="store_true", help="Install/update the current user's systemd unit.")
    p_ens.add_argument("--dry-run", action="store_true", help="Print what would be done without changing anything.")
    p_ens.add_argument("--strict", action="store_true", help="Return non-zero if SearXNG is skipped or fails.")
    p_ens.add_argument("--host", default=DEFAULT_HOST)
    p_ens.add_argument("--port", type=int, default=DEFAULT_PORT)
    args = parser.parse_args(argv)

    if args.cmd == "ensure":
        sys_svc: Optional[bool] = True if args.system else (False if args.user else None)
        res = ensure_local_search(
            Path.home(),
            system_service=sys_svc,
            dry=args.dry_run,
            host=args.host,
            port=args.port,
        )
        if args.strict and res.get("status") in ("failed", "skipped", "shared_system_unhealthy"):
            return 1
        return 0
    return 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))


# --- Optional websurfx helpers (kept for residential self-hosted installs if desired) ---

def render_config_lua(
    *,
    host: str = DEFAULT_HOST,
    port: int = DEFAULT_PORT,
    threads: int = 2,
    safe_search: int = 1,
    enabled_engines: Iterable[str] = DEFAULT_ENGINES,
) -> str:
    """Render an optional minimal `config.lua` for websurfx (loopback-only, zero query logs)."""
    _check_loopback_and_port(host, port)
    enabled_set = {e.strip() for e in enabled_engines if e.strip()}
    engines_block = "\n".join(
        f"\t{name} = {'true' if name in enabled_set else 'false'}," for name in ALL_KNOWN_ENGINES
    )
    return (
        f"-- Generated by BipAgents installer (websurfx pinned commit {WEBSURFX_COMMIT[:12]}, {WEBSURFX_LICENSE})\n"
        "logging = false\n"
        "debug = false\n"
        f"threads = {max(1, min(int(threads), 4))}\n"
        f'port = "{int(port)}"\n'
        f'binding_ip = "{host}"\n'
        "production_use = false\n"
        "request_timeout = 20\n"
        "tcp_connection_keep_alive = 30\n"
        "pool_idle_connection_timeout = 30\n"
        "rate_limiter = {\n\tnumber_of_requests = 60,\n\ttime_limit = 3,\n}\n"
        "https_adaptive_window_size = true\n"
        "operating_system_tls_certificates = true\n"
        "number_of_https_connections = 8\n"
        "client_connection_keep_alive = 60\n"
        f"safe_search = {max(0, min(int(safe_search), 4))}\n"
        'colorscheme = "catppuccin-mocha"\n'
        'theme = "simple"\n'
        "animation = nil\n"
        'redis_url = "redis://127.0.0.1:6379"\n'
        "cache_expiry_time = 600\n"
        "http_cache_expiry_time = 60\n"
        f"upstream_search_engines = {{\n{engines_block}\n}}\n"
        'searx_url = "http://127.0.0.1:1"\n'
        'librex_url = "http://127.0.0.1:1"\n'
        "proxy = nil\n"
    )


def write_layout(
    install_dir: Path,
    *,
    binary: Path,
    host: str = DEFAULT_HOST,
    port: int = DEFAULT_PORT,
    enabled_engines: Iterable[str] = DEFAULT_ENGINES,
) -> Path:
    """Create `<install_dir>/{websurfx/config.lua,public}` for optional websurfx."""
    cfg_dir = install_dir / "websurfx"
    pub_dir = install_dir / "public"
    cfg_dir.mkdir(parents=True, exist_ok=True)
    pub_dir.mkdir(parents=True, exist_ok=True)
    cfg_path = cfg_dir / "config.lua"
    cfg_path.write_text(
        render_config_lua(host=host, port=port, enabled_engines=enabled_engines),
        encoding="utf-8",
    )
    os.chmod(cfg_path, 0o644)
    if not binary.exists():
        raise FileNotFoundError(f"websurfx binary missing: {binary}")
    return cfg_path


def verify_pinned_checkout(repo_dir: Path) -> str:
    """Verify that `repo_dir` is checked out at the audited `WEBSURFX_COMMIT`."""
    sha = subprocess.check_output(["git", "-C", str(repo_dir), "rev-parse", "HEAD"], text=True).strip()
    if sha != WEBSURFX_COMMIT:
        raise RuntimeError(f"websurfx checkout mismatch: got {sha}, expected pinned {WEBSURFX_COMMIT}")
    return sha
