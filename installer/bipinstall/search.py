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

import json
import os
import secrets
import shutil
import subprocess
import time
import urllib.error
import urllib.parse
import urllib.request
from datetime import datetime, timezone
from pathlib import Path
from typing import Callable, Dict, Iterable, List, Optional, Tuple

PIN_FILE = Path(__file__).resolve().with_name("searxng-pin.json")
SEARXNG_LICENSE = "AGPL-3.0"
DEFAULT_REPOSITORY = "docker.io/searxng/searxng"

# 5 lean engines: 4 general web engines verified on Hetzner + Wikipedia (FR & EN).
SEARXNG_ENGINES = (
    ("yahoo", "yahoo", "yh"),
    ("google cse", "google_cse", "goc"),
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

# Embedded 1-process Flask/Werkzeug runner (replaces Granian master + resource tracker + worker):
# blocks every non-JSON / visual UI route with HTTP 404 and silences access logs completely.
SINGLE_PROCESS_RUNNER = (
    "import logging\n"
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
    """Write `<install_dir>/settings.yml` (mode 0600) and `<install_dir>/run_json_only.py` (mode 0644)."""
    install_dir.mkdir(parents=True, exist_ok=True)
    settings_path = install_dir / "settings.yml"
    settings_path.write_text(
        render_searxng_settings(secret_key=secret_key, default_lang=default_lang, pin=pin),
        encoding="utf-8",
    )
    os.chmod(settings_path, 0o600)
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
        raise


def follow_pinned_searxng(home: Path, say: Callable[[str], None] = print) -> Optional[str]:
    """Called by normal place updates (`upgrade.py`) when `rust_agent` is active: keeps SearXNG on the pinned digest."""
    unit_path = home / ".config" / "systemd" / "user" / SERVICE_NAME
    if not unit_path.exists():
        return None
    if not shutil.which("podman"):
        return None
    install_dir = home / ".local" / "share" / "bipagents" / "search"
    res = ensure_searxng_service(install_dir=install_dir, unit_path=unit_path, system_service=False)
    status = res.get("status")
    if status == "updated":
        msg = f"Local search (SearXNG {res.get('version') or res.get('image')}) updated and verified (FR/EN)."
        say(msg)
        return msg
    if status == "rolled_back":
        msg = f"Local search update failed verification ({res.get('error')}): kept previous working version."
        say(msg)
        return msg
    return None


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
