"""Local per-server web search service (`bipagents-search.service`), backed by stripped 1-process SearXNG (AGPL-3.0).

One loopback-only instance (`127.0.0.1:8888`) serves all places on an offer server.
A home install has its own loopback port per account.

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
import re
import secrets
import shutil
import socket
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
REQUIREMENTS_LOCK_FILE = Path(__file__).resolve().with_name("searxng-requirements.lock")
SEARXNG_LICENSE = "AGPL-3.0"
DEFAULT_REPOSITORY = "docker.io/searxng/searxng"
DEFAULT_GIT_REPO = "https://github.com/searxng/searxng.git"
DEFAULT_GIT_COMMIT = "41017942909eb759cf3f0ed820d7b8001582ef0a"
MACOS_LAUNCHD_LABEL = "io.github.bipagents.search"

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
SYSTEMD_DIR = Path("/etc/systemd/system")
SYSTEM_UNIT_PATH = SYSTEMD_DIR / SERVICE_NAME
SYSTEM_FAILURE = Path("/run/bipagents-search.failure")
DOORS_RULES = Path("/etc/bipagents/doors.nft")


def _repair_legacy_redirect(run) -> None:
    """Keep 1.2.2's 443 router from intercepting forwarded HTTPS on the Podman bridge.

    The old agent owns doors.nft. It can replace the table itself AFTER starting HAProxy,
    or when recovering a missing table. Check again at the end of its oneshot service.
    """
    try:
        rules = DOORS_RULES.read_text(encoding="ascii")
    except FileNotFoundError:
        rules = ""  # Place 1 may open its door for the first time on a later beat.
    chain = ["inet", "bipagents_doors", "prerouting"]
    exception = ["iifname", "podman0", "fib", "daddr", "type", "unicast", "tcp", "dport", "443", "return"]
    insert = ["/usr/sbin/nft", "insert", "rule", *chain, *exception]
    # Only the unprotected legacy chain has a bare redirect as its first HTTPS rule.
    # A preceding return (numeric or named), a local-only redirect or no chain needs nothing.
    check = ("/usr/sbin/nft -n list chain inet bipagents_doors prerouting 2>/dev/null "
             '| grep -m1 "tcp dport 443 " | grep -q "^[[:space:]]*tcp dport 443 redirect to :440$"')
    overrides = {
        "doors": "[Service]\nExecStartPost=-" + " ".join(insert) + "\n",
        "seats": f"[Service]\nExecStartPost=-/bin/sh -c 'if {check}; then {' '.join(insert)}; fi'\n",
    }
    local_only = "fib daddr type local tcp dport 443 redirect to :440" in rules
    changed = False
    for service, content in overrides.items():
        path = SYSTEMD_DIR / f"bipagents-{service}.service.d/50-search.conf"
        previous = path.read_text() if path.exists() else None
        if local_only and previous == content:
            path.unlink()
            changed = True
        elif not local_only and previous is None:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content, encoding="ascii")
            changed = True
    if changed:
        run(["systemctl", "daemon-reload"])
    if "    tcp dport 443 redirect to :440" not in rules.splitlines():
        return
    try:
        current = run(["/usr/sbin/nft", "-n", "list", "chain", *chain]).stdout
        # Debian 13's nft -n prints RTN_UNICAST as 1, even for a rule added by name.
        normalized = current.replace('"', "").replace("fib daddr type 1 ", "fib daddr type unicast ")
        if " ".join(exception) not in normalized:
            run(insert)
    except subprocess.CalledProcessError:
        # The router may stop between listing and inserting. Only a confirmed absence is safe.
        if "table inet bipagents_doors" in run(["/usr/sbin/nft", "list", "tables"]).stdout.splitlines():
            raise


def _failure_stage(exc: Exception) -> str:
    """Only fixed labels cross from the host to places. Never forward a command or engine response."""
    if isinstance(exc, (subprocess.CalledProcessError, subprocess.TimeoutExpired)):
        cmd = exc.cmd
        if isinstance(cmd, (list, tuple)) and cmd:
            program = Path(cmd[0]).name
            if program == "nft":
                return "door redirect repair failed"
            if program == "ufw":
                return "firewall rules failed"
            if program == "podman":
                return "Podman image pull failed"
            if program == "systemctl":
                return "systemd start or reload failed"
    if isinstance(exc, FileNotFoundError):
        return "missing host dependency"
    text = str(exc)
    if "0 usable results" in text:
        if "SSL" in text:
            return "TLS verification failed; check the 443 door redirect"
        return "no usable search results " + ("FR" if "fr-FR" in text else "EN")
    if "visual route" in text:
        return "HTML isolation check failed"
    if "Server search" in text:
        return "systemd service identity check failed"
    if isinstance(exc, (TimeoutError, urllib.error.URLError)) or "did not become ready" in text:
        return "endpoint unavailable"
    return "host setup failed"


def _host_failure(reason: str) -> None:
    """The 1.2.2 manager only returns a boolean. Leave the failure stage readable until repair or reboot."""
    try:
        if reason:
            SYSTEM_FAILURE.write_text(reason, encoding="ascii")
            SYSTEM_FAILURE.chmod(0o644)
        else:
            SYSTEM_FAILURE.unlink(missing_ok=True)
    except OSError:
        pass  # diagnostic only


def _missing_reason() -> str:
    try:
        reason = SYSTEM_FAILURE.read_text(encoding="ascii")
    except (OSError, UnicodeError):
        reason = ""
    return reason or "system unit missing; check host preparation"


# Embedded 1-process Flask/Werkzeug runner (replaces Granian master + resource tracker + worker):
# blocks every non-JSON / visual UI route with HTTP 404 and silences access logs completely.
SINGLE_PROCESS_RUNNER = (
    "import logging, sys\n"
    "if '/usr/local/searxng' not in sys.path:\n"
    "    sys.path.insert(0, '/usr/local/searxng')\n"
    "logging.getLogger('werkzeug').setLevel(logging.CRITICAL)\n"
    "logging.getLogger('searx').setLevel(logging.CRITICAL)\n"
    "logging.getLogger('searx.engines').setLevel(logging.CRITICAL)\n"
    "logging.getLogger('searx.botdetection').setLevel(logging.CRITICAL)\n"
    "from flask import abort, request\n"
    "from werkzeug.serving import WSGIRequestHandler, make_server\n"
    "from searx.webapp import app\n"
    "class _QuietHandler(WSGIRequestHandler):\n"
    "    def log(self, type, message, *args): pass\n"
    "    def log_request(self, code='-', size='-'): pass\n"
    "@app.before_request\n"
    "def _json_api_only():\n"
    "    if request.path == '/healthz':\n"
    "        return None\n"
    "    if request.path != '/search' or request.args.get('format') != 'json':\n"
    "        abort(404)\n"
    "make_server('0.0.0.0', 8080, app, threaded=True, request_handler=_QuietHandler).serve_forever()\n"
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
    """Load the pinned SearXNG image & git commit metadata from `searxng-pin.json`."""
    data = json.loads(pin_path.read_text(encoding="utf-8"))
    digest = str(data.get("digest", "")).strip()
    if not digest.startswith("sha256:") or len(digest) != 71:
        raise ValueError(f"invalid searxng digest in {pin_path}: {digest!r}")
    repo = str(data.get("repository", DEFAULT_REPOSITORY)).strip() or DEFAULT_REPOSITORY
    git_repo = str(data.get("git_repo", DEFAULT_GIT_REPO)).strip() or DEFAULT_GIT_REPO
    git_commit = str(data.get("git_commit", DEFAULT_GIT_COMMIT)).strip() or DEFAULT_GIT_COMMIT
    return {
        "repository": repo,
        "tag": str(data.get("tag", "latest")).strip() or "latest",
        "digest": digest,
        "image": f"{repo}@{digest}",
        "version": str(data.get("version", "")).strip(),
        "git_repo": git_repo,
        "git_commit": git_commit,
        "license": str(data.get("license", SEARXNG_LICENSE)).strip() or SEARXNG_LICENSE,
        "updated_at": str(data.get("updated_at", "")).strip(),
    }


def save_searxng_pin(
    *,
    digest: str,
    version: str = "",
    repository: str = DEFAULT_REPOSITORY,
    tag: str = "latest",
    git_repo: str = DEFAULT_GIT_REPO,
    git_commit: str = DEFAULT_GIT_COMMIT,
    pin_path: Path = PIN_FILE,
) -> Dict[str, str]:
    """Atomically write the verified SearXNG digest & git commit pin."""
    if not digest.startswith("sha256:") or len(digest) != 71:
        raise ValueError(f"refused invalid sha256 digest: {digest!r}")
    payload = {
        "repository": repository,
        "tag": tag,
        "digest": digest,
        "version": version,
        "git_repo": git_repo or DEFAULT_GIT_REPO,
        "git_commit": git_commit or DEFAULT_GIT_COMMIT,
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
    notify: bool = False,
) -> List[str]:
    """Build the hardened 1-process Podman command for stripped JSON-only SearXNG."""
    _check_loopback_and_port(host, port)
    img = image or load_searxng_pin()["image"]
    argv = [runtime, "run"]
    argv.append("-d" if detach else "--rm")
    if notify:
        # Podman publishes the loopback port before conmon reports readiness.
        # With Type=simple the launcher is active even while a bind is failing.
        argv.append("--sdnotify=conmon")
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
            notify=system_service,
        )
    )
    lines = [
        "[Unit]",
        f"Description=BipAgents local web search (SearXNG {info['version'] or info['digest'][:19]}, 1-process JSON)",
        "After=network-online.target",
        "Wants=network-online.target",
        "",
        "[Service]",
        *(["Type=notify", "NotifyAccess=all"] if system_service else ["Type=simple"]),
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

    if system_service:
        from .shared_hermes import offer_server
        if offer_server():
            _repair_legacy_redirect(exec_cmd)
            # Debian 13: ufw's FORWARD DROP still applies after netavark accepts a packet.
            # Repair existing hosts too, before checking even an unchanged unit. Keep the
            # root bridge isolated from host loopback and allow only DNS and HTTPS out.
            for protocol, ports in (("udp", "53"), ("tcp", "53,443")):
                exec_cmd(["ufw", "route", "allow", "in", "on", "podman0", "proto", protocol,
                          "from", "10.88.0.0/16", "to", "any", "port", ports])

    def verify(url):
        check = verifier or verify_searxng_endpoint
        if system_service:
            return _verify_system_search(unit_path, url, check, run_cmd)
        return check(url)

    pin = load_searxng_pin(pin_path)
    target_image = pin["image"]
    base_url = f"http://{host}:{int(port)}"

    prev_unit = unit_path.read_text(encoding="utf-8") if unit_path.exists() else None
    prev_settings = (install_dir / "settings.yml").read_text(encoding="utf-8") if (install_dir / "settings.yml").exists() else None
    prev_runner = (install_dir / "run_json_only.py").read_text(encoding="utf-8") if (install_dir / "run_json_only.py").exists() else None

    if (
        prev_unit
        and target_image in prev_unit
        and "run_json_only.py" in prev_unit
        and f"{host}:{int(port)}:8080" in prev_unit
    ):
        # Also ensure settings.yml has no removed engines (e.g. legacy `google_cse`) and runner is current
        if (
            prev_settings
            and "google_cse" not in prev_settings
            and "google cse" not in prev_settings
            and prev_runner == SINGLE_PROCESS_RUNNER
        ):
            try:
                verify(base_url)
                return {"status": "unchanged", "image": target_image, "version": pin["version"], "url": base_url, "port": int(port)}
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
    try:
        # A notify unit can fail at startup, before the HTTP check, e.g. if the port is taken.
        exec_cmd(ctl + ["enable", "--now", SERVICE_NAME]).check_returncode()
        exec_cmd(ctl + ["restart", SERVICE_NAME]).check_returncode()
        if verifier is None:
            wait_searxng_ready(base_url, deadline_seconds=25.0)
        result = verify(base_url)
        return {"status": "updated", "image": target_image, "version": pin["version"], "verify": result, "url": base_url, "port": int(port)}
    except Exception as exc:
        # Automatic rollback to previous working unit & settings!
        if prev_unit is not None:
            unit_path.write_text(prev_unit, encoding="utf-8")
            if prev_settings is not None:
                (install_dir / "settings.yml").write_text(prev_settings, encoding="utf-8")
            if prev_runner is not None:
                (install_dir / "run_json_only.py").write_text(prev_runner, encoding="utf-8")
            exec_cmd(ctl + ["daemon-reload"])
            exec_cmd(ctl + ["restart", SERVICE_NAME]).check_returncode()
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


def _system_invocation(unit: Path, url: str, run_cmd=None) -> str:
    """Identify the loaded Podman unit that successfully published this loopback address."""
    expected = {"Type": "notify", "NotifyAccess": "all", "LoadState": "loaded",
                "ActiveState": "active", "SubState": "running", "NeedDaemonReload": "no",
                "FragmentPath": str(unit)}
    fields = (*expected, "InvocationID", "ExecStart")
    cmd = ["systemctl", "show", SERVICE_NAME, "--property=" + ",".join(fields)]
    result = run_cmd(cmd) if run_cmd else subprocess.run(cmd, check=True, capture_output=True, text=True, timeout=10)
    props = dict(line.split("=", 1) for line in (result.stdout or "").splitlines() if "=" in line)
    invocation = props.get("InvocationID", "")
    if result.returncode or not expected.items() <= props.items() or not re.fullmatch(r"[a-f0-9]{32}", invocation):
        raise RuntimeError("Server search is not running under its loaded notification service")
    lines = unit.read_text(encoding="utf-8").splitlines()
    command = next((line[10:] for line in lines if line.startswith("ExecStart=")), "")
    bind = urllib.parse.urlsplit(url).netloc
    if ("Type=notify" not in lines or "NotifyAccess=all" not in lines
            or f"argv[]={command} ;" not in props.get("ExecStart", "")
            or f"/podman run --rm --sdnotify=conmon --name {CONTAINER_NAME} -p {bind}:8080 " not in command):
        raise RuntimeError("Server search service does not publish the expected address")
    return invocation


def _verify_system_search(unit: Path, url: str, verify, run_cmd=None):
    """Both the host installer and each place require one live invocation throughout verification."""
    before = _system_invocation(unit, url, run_cmd)
    result = verify(url)
    if not result.get("ok") or before != _system_invocation(unit, url, run_cmd):
        raise RuntimeError("Server search failed verification or restarted during the check")
    return result


def _endpoint_healthy(base_url: str, timeout: float = 2.0) -> bool:
    try:
        with urllib.request.urlopen(f"{base_url.rstrip('/')}/healthz", timeout=timeout) as r:
            return r.status == 200
    except Exception:
        return False


def _port_in_use(host: str, port: int, timeout: float = 0.5) -> bool:
    """Return True if anything is already listening on loopback `(host, port)` (N2 guard)."""
    try:
        with socket.create_connection((host, int(port)), timeout=timeout):
            return True
    except OSError:
        return False


def _lockfile_matches_commit(lock_path: Path, commit: str) -> bool:
    """Return True if `lock_path` exists, declares SHA-256 hashes, and matches `commit`."""
    if not lock_path.is_file():
        return False
    try:
        head = lock_path.read_text(encoding="utf-8")
    except OSError:
        return False
    first_lines = "\n".join(head.splitlines()[:5])
    return (commit in first_lines) and ("--hash=sha256:" in head)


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


def render_direct_runner(
    src_dir: Path,
    *,
    host: str = DEFAULT_HOST,
    port: int = DEFAULT_PORT,
    tmp_dir: Optional[Path] = None,
) -> str:
    """Render the 1-process JSON-only Flask/Werkzeug runner for container-free direct SearXNG (Mac & no-Podman Linux).

    Enforces loopback-only bind (`127.0.0.1`), isolates `TMPDIR`/`tempfile.tempdir` per account so SearXNG's SQLite
    cache (`sxng_cache_*.db`) never collides in shared `/tmp` (N3), blocks all non-JSON / visual UI routes with
    HTTP 404, and silences all query & access logs.
    """
    _check_loopback_and_port(host, port)
    tmp_setup = ""
    if tmp_dir is not None:
        tmp_setup = (
            f"TMP_DIR = {str(tmp_dir)!r}\n"
            "os.makedirs(TMP_DIR, mode=0o700, exist_ok=True)\n"
            "os.environ['TMPDIR'] = TMP_DIR\n"
            "os.environ['TEMP'] = TMP_DIR\n"
            "os.environ['TMP'] = TMP_DIR\n"
            "tempfile.tempdir = TMP_DIR\n"
        )
    return (
        "import logging, os, sys, tempfile\n"
        f"{tmp_setup}"
        f"SRC = {str(src_dir)!r}\n"
        "if SRC not in sys.path:\n"
        "    sys.path.insert(0, SRC)\n"
        "logging.getLogger('werkzeug').setLevel(logging.CRITICAL)\n"
        "logging.getLogger('searx').setLevel(logging.CRITICAL)\n"
        "logging.getLogger('searx.engines').setLevel(logging.CRITICAL)\n"
        "logging.getLogger('searx.botdetection').setLevel(logging.CRITICAL)\n"
        "from flask import abort, request\n"
        "from werkzeug.serving import WSGIRequestHandler, make_server\n"
        "from searx.webapp import app\n"
        "class _QuietHandler(WSGIRequestHandler):\n"
        "    def log(self, type, message, *args): pass\n"
        "    def log_request(self, code='-', size='-'): pass\n"
        "@app.before_request\n"
        "def _json_api_only():\n"
        "    if request.path == '/healthz':\n"
        "        return None\n"
        "    if request.path != '/search' or request.args.get('format') != 'json':\n"
        "        abort(404)\n"
        f"make_server({host!r}, {int(port)}, app, threaded=True, request_handler=_QuietHandler).serve_forever()\n"
    )


def render_searxng_direct_systemd_unit(
    *,
    python_bin: Path,
    runner_path: Path,
    settings_path: Path,
    src_dir: Path,
    host: str = DEFAULT_HOST,
    port: int = DEFAULT_PORT,
    memory_max: str = DEFAULT_MEMORY_MAX,
    version: str = "",
    tmp_dir: Optional[Path] = None,
) -> str:
    """Render a hardened user systemd unit running direct Python-venv SearXNG (1 process, loopback-only, zero logs)."""
    _check_loopback_and_port(host, port)
    account_tmp = tmp_dir or (settings_path.parent / "tmp")
    lines = [
        "[Unit]",
        f"Description=BipAgents local web search (SearXNG {version or 'direct'}, 1-process JSON, direct Python)",
        "After=network-online.target",
        "Wants=network-online.target",
        "",
        "[Service]",
        "Type=simple",
        f"WorkingDirectory={src_dir}",
        f"Environment=SEARXNG_SETTINGS_PATH={settings_path}",
        f"Environment=TMPDIR={account_tmp}",
        f"Environment=TEMP={account_tmp}",
        f"Environment=TMP={account_tmp}",
        "Environment=PYTHONOPTIMIZE=2",
        "Environment=PYTHONDONTWRITEBYTECODE=1",
        "Environment=MALLOC_ARENA_MAX=2",
        "Environment=MALLOC_TRIM_THRESHOLD_=65536",
        f"ExecStart={python_bin} {runner_path}",
        "Restart=on-failure",
        "RestartSec=5",
        f"MemoryMax={memory_max}",
        "NoNewPrivileges=true",
        "StandardOutput=null",
        "StandardError=journal",
        "",
        "[Install]",
        "WantedBy=default.target",
        "",
    ]
    return "\n".join(lines)


def render_searxng_launchd_plist(
    *,
    python_bin: Path,
    runner_path: Path,
    settings_path: Path,
    src_dir: Path,
    host: str = DEFAULT_HOST,
    port: int = DEFAULT_PORT,
    label: str = MACOS_LAUNCHD_LABEL,
    tmp_dir: Optional[Path] = None,
) -> str:
    """Render a macOS LaunchAgent plist running direct Python-venv SearXNG (1 process, loopback-only, zero logs)."""
    import xml.sax.saxutils as sx
    _check_loopback_and_port(host, port)
    err_log = settings_path.with_name("stderr.log")
    account_tmp = tmp_dir or (settings_path.parent / "tmp")
    return (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" '
        '"http://www.apple.com/DTDs/PropertyList-1.0.dtd">\n'
        '<plist version="1.0">\n'
        "<dict>\n"
        f"  <key>Label</key><string>{sx.escape(label)}</string>\n"
        "  <key>ProgramArguments</key>\n"
        "  <array>\n"
        f"    <string>{sx.escape(str(python_bin))}</string>\n"
        f"    <string>{sx.escape(str(runner_path))}</string>\n"
        "  </array>\n"
        f"  <key>WorkingDirectory</key><string>{sx.escape(str(src_dir))}</string>\n"
        "  <key>EnvironmentVariables</key>\n"
        "  <dict>\n"
        f"    <key>SEARXNG_SETTINGS_PATH</key><string>{sx.escape(str(settings_path))}</string>\n"
        f"    <key>TMPDIR</key><string>{sx.escape(str(account_tmp))}</string>\n"
        f"    <key>TEMP</key><string>{sx.escape(str(account_tmp))}</string>\n"
        f"    <key>TMP</key><string>{sx.escape(str(account_tmp))}</string>\n"
        "    <key>PYTHONOPTIMIZE</key><string>2</string>\n"
        "    <key>PYTHONDONTWRITEBYTECODE</key><string>1</string>\n"
        "  </dict>\n"
        "  <key>RunAtLoad</key><true/>\n"
        "  <key>KeepAlive</key><true/>\n"
        "  <key>StandardOutPath</key><string>/dev/null</string>\n"
        f"  <key>StandardErrorPath</key><string>{sx.escape(str(err_log))}</string>\n"
        "</dict>\n"
        "</plist>\n"
    )


def _find_python_for_direct() -> Optional[str]:
    """Locate a Python 3.10+ interpreter suitable for SearXNG's isolated venv."""
    for cand in (sys.executable, shutil.which("python3.12"), shutil.which("python3.11"), shutil.which("python3")):
        if not cand or not Path(cand).exists():
            continue
        try:
            out = subprocess.run(
                [cand, "-c", "import sys; print(sys.version_info >= (3, 10))"],
                capture_output=True, text=True, timeout=5, check=False,
            ).stdout.strip()
            if out == "True":
                return cand
        except Exception:
            continue
    return None


def _install_direct_release(
    release_dir: Path,
    pin: Dict[str, str],
    exec_cmd: Callable[[List[str]], subprocess.CompletedProcess],
    *,
    lock_path: Optional[Path] = None,
) -> Tuple[Path, Path]:
    """Fetch pinned SearXNG commit into `release_dir/src` and build isolated `release_dir/venv`
    using SHA-256 hash-verified transitive dependencies (`--require-hashes --no-deps`)."""
    commit = pin["git_commit"]
    repo = pin["git_repo"]
    src_dir = release_dir / "src"
    venv_dir = release_dir / "venv"
    venv_python = venv_dir / "bin" / "python"

    if src_dir.is_dir() and venv_python.exists():
        # Verify already-installed release matches exact pinned commit
        try:
            head = subprocess.run(
                ["git", "-C", str(src_dir), "rev-parse", "HEAD"],
                capture_output=True, text=True, check=True,
            ).stdout.strip()
            if head == commit:
                return src_dir, venv_python
        except Exception:
            pass

    if release_dir.exists():
        shutil.rmtree(release_dir, ignore_errors=True)
    src_dir.mkdir(parents=True, exist_ok=True)
    exec_cmd(["git", "init", "-q", str(src_dir)])
    exec_cmd(["git", "-C", str(src_dir), "remote", "add", "origin", repo])
    exec_cmd(["git", "-C", str(src_dir), "fetch", "--depth", "1", "origin", commit])
    exec_cmd(["git", "-C", str(src_dir), "checkout", "-q", "FETCH_HEAD"])

    head = exec_cmd(["git", "-C", str(src_dir), "rev-parse", "HEAD"]).stdout.strip()
    if head and head != commit:
        raise RuntimeError(f"SearXNG checkout mismatch: got {head}, expected pinned {commit}")

    cand_lock = lock_path if lock_path is not None else REQUIREMENTS_LOCK_FILE
    use_locked = _lockfile_matches_commit(cand_lock, commit)
    if not use_locked and commit == DEFAULT_GIT_COMMIT:
        raise RuntimeError(f"missing or mismatched SHA-256 lockfile for SearXNG {commit[:12]}: {cand_lock}")
    req_file = cand_lock if use_locked else (src_dir / "requirements.txt")
    hash_flags = ["--require-hashes", "--no-deps"] if use_locked else []

    uv_bin = shutil.which("uv") or (
        str(Path.home() / ".local" / "bin" / "uv") if (Path.home() / ".local" / "bin" / "uv").exists() else None
    )
    py_bin = _find_python_for_direct()
    if uv_bin:
        venv_args = [uv_bin, "venv", str(venv_dir)]
        if py_bin:
            venv_args += ["--python", py_bin]
        exec_cmd(venv_args)
        exec_cmd([uv_bin, "pip", "install", "--quiet", "--python", str(venv_python), *hash_flags, "-r", str(req_file)])
    else:
        if not py_bin:
            raise RuntimeError("Python 3.10+ is required for direct SearXNG")
        exec_cmd([py_bin, "-m", "venv", str(venv_dir)])
        exec_cmd([str(venv_python), "-m", "pip", "install", "--quiet", *hash_flags, "-r", str(req_file)])
    return src_dir, venv_python


def _set_current_symlink(install_dir: Path, target: Path) -> None:
    link = install_dir / "current"
    tmp = install_dir / f".current.{os.getpid()}.tmp"
    tmp.unlink(missing_ok=True)
    os.symlink(target, tmp)
    os.replace(tmp, link)


def _prune_direct_releases(install_dir: Path, keep_names: Iterable[str], keep_max: int = 2) -> None:
    rel_root = install_dir / "releases"
    if not rel_root.is_dir():
        return
    keep = set(keep_names)
    others = sorted(
        (p for p in rel_root.iterdir() if p.is_dir() and p.name not in keep),
        key=lambda p: p.stat().st_mtime,
        reverse=True,
    )
    for old in others[max(0, keep_max - len(keep)):]:
        shutil.rmtree(old, ignore_errors=True)


def _launchctl_reload(
    exec_cmd: Callable[[List[str]], subprocess.CompletedProcess],
    uid: int,
    label: str,
    unit_path: Path,
) -> None:
    """Reload a macOS LaunchAgent reliably (launchd bootout is async, so retry bootstrap briefly on EIO)."""
    try:
        exec_cmd(["launchctl", "bootout", f"gui/{uid}/{label}"])
    except Exception:
        pass
    last_exc: Optional[Exception] = None
    for attempt in range(5):
        try:
            exec_cmd(["launchctl", "bootstrap", f"gui/{uid}", str(unit_path)])
            last_exc = None
            break
        except Exception as exc:
            last_exc = exc
            if attempt < 4:
                time.sleep(0.3)
    if last_exc is not None:
        raise last_exc
    try:
        exec_cmd(["launchctl", "kickstart", "-k", f"gui/{uid}/{label}"])
    except Exception:
        pass


def ensure_searxng_direct(
    *,
    install_dir: Path,
    unit_path: Path,
    host: str = DEFAULT_HOST,
    port: int = DEFAULT_PORT,
    memory_max: str = DEFAULT_MEMORY_MAX,
    pin_path: Path = PIN_FILE,
    system_os: Optional[str] = None,
    launchd_label: str = MACOS_LAUNCHD_LABEL,
    run_cmd: Optional[Callable[[List[str]], subprocess.CompletedProcess]] = None,
    installer: Optional[Callable[[Path, Dict[str, str]], Tuple[Path, Path]]] = None,
    verifier: Optional[Callable[[str], Dict[str, object]]] = None,
) -> Dict[str, object]:
    """Install or update container-free direct Python-venv SearXNG (macOS LaunchAgent or Linux systemd user unit),
    with pinned git commit, 5 engines, JSON-only, UI 404, 1 process, loopback-only, zero logs, FR/EN verification,
    and automatic rollback to the previous working release on verification failure (Alex 11/12)."""
    _check_loopback_and_port(host, port)
    os_name = system_os or platform.system()
    exec_cmd = run_cmd or (lambda argv: subprocess.run(argv, check=True, capture_output=True, text=True))
    verify = verifier or verify_searxng_endpoint
    pin = load_searxng_pin(pin_path)
    commit = pin["git_commit"]
    base_url = f"http://{host}:{int(port)}"

    install_dir.mkdir(parents=True, exist_ok=True)
    os.chmod(install_dir, 0o700)
    tmp_dir = install_dir / "tmp"
    tmp_dir.mkdir(parents=True, exist_ok=True)
    os.chmod(tmp_dir, 0o700)
    current_link = install_dir / "current"
    prev_release = Path(os.readlink(current_link)) if current_link.is_symlink() else None
    prev_unit = unit_path.read_text(encoding="utf-8") if unit_path.exists() else None
    prev_settings = (install_dir / "settings.yml").read_text(encoding="utf-8") if (install_dir / "settings.yml").exists() else None
    prev_runner = (install_dir / "run_direct.py").read_text(encoding="utf-8") if (install_dir / "run_direct.py").exists() else None

    rel_name = commit[:12]
    release_dir = install_dir / "releases" / rel_name
    expected_runner = render_direct_runner(install_dir / "current" / "src", host=host, port=port, tmp_dir=tmp_dir)

    if (
        prev_unit
        and "TMPDIR" in prev_unit
        and prev_release is not None
        and prev_release.name == rel_name
        and prev_runner == expected_runner
        and prev_settings
        and "google_cse" not in prev_settings
        and "google cse" not in prev_settings
    ):
        try:
            verify(base_url)
            return {"status": "unchanged", "mode": "direct", "commit": commit, "version": pin["version"], "url": base_url, "port": int(port)}
        except Exception:
            pass  # unhealthy: proceed to refresh/restart

    if installer is not None:
        _src_dir, _venv_py = installer(release_dir, pin)
    else:
        lock_candidate = pin_path.with_name("searxng-requirements.lock")
        _src_dir, _venv_py = _install_direct_release(
            release_dir,
            pin,
            exec_cmd,
            lock_path=lock_candidate if lock_candidate.is_file() else REQUIREMENTS_LOCK_FILE,
        )

    _set_current_symlink(install_dir, release_dir)
    cur_src = install_dir / "current" / "src"
    cur_py = install_dir / "current" / "venv" / "bin" / "python"

    settings_path = install_dir / "settings.yml"
    settings_path.write_text(render_searxng_settings(pin=pin), encoding="utf-8")
    os.chmod(settings_path, 0o600)
    runner_path = install_dir / "run_direct.py"
    runner_path.write_text(expected_runner, encoding="utf-8")
    os.chmod(runner_path, 0o600)

    unit_path.parent.mkdir(parents=True, exist_ok=True)
    if os_name == "Darwin":
        unit_text = render_searxng_launchd_plist(
            python_bin=cur_py,
            runner_path=runner_path,
            settings_path=settings_path,
            src_dir=cur_src,
            host=host,
            port=port,
            label=launchd_label,
            tmp_dir=tmp_dir,
        )
        unit_path.write_text(unit_text, encoding="utf-8")
        _launchctl_reload(exec_cmd, os.getuid(), launchd_label, unit_path)
    else:
        unit_text = render_searxng_direct_systemd_unit(
            python_bin=cur_py,
            runner_path=runner_path,
            settings_path=settings_path,
            src_dir=cur_src,
            host=host,
            port=port,
            memory_max=memory_max,
            version=pin["version"] or rel_name,
            tmp_dir=tmp_dir,
        )
        unit_path.write_text(unit_text, encoding="utf-8")
        exec_cmd(["systemctl", "--user", "daemon-reload"])
        exec_cmd(["systemctl", "--user", "enable", "--now", SERVICE_NAME])
        exec_cmd(["systemctl", "--user", "restart", SERVICE_NAME])

    try:
        if verifier is None:
            wait_searxng_ready(base_url, deadline_seconds=30.0)
            if os_name == "Darwin" and run_cmd is None:
                # N2: confirm OUR LaunchAgent actually owns a live PID (not crash-looping behind another process on port)
                lp = subprocess.run(
                    ["launchctl", "print", f"gui/{os.getuid()}/{launchd_label}"],
                    capture_output=True, text=True, check=False, timeout=5,
                )
                if lp.returncode != 0 or "\tpid = " not in (lp.stdout or ""):
                    raise RuntimeError(f"LaunchAgent {launchd_label} has no live PID after startup")
        result = verify(base_url)
        _prune_direct_releases(install_dir, keep_names=[rel_name], keep_max=2)
        return {"status": "updated", "mode": "direct", "commit": commit, "version": pin["version"], "verify": result, "url": base_url, "port": int(port)}
    except Exception as exc:
        # Automatic rollback to previous working direct release!
        if prev_unit is not None and prev_release is not None and prev_release.exists():
            _set_current_symlink(install_dir, prev_release)
            # D-d: never regress TMPDIR back to shared /tmp if the previous unit/runner predated TMPDIR isolation.
            rb_unit = prev_unit
            if "TMPDIR" not in rb_unit:
                if os_name == "Darwin":
                    rb_unit = render_searxng_launchd_plist(
                        python_bin=cur_py,
                        runner_path=runner_path,
                        settings_path=settings_path,
                        src_dir=cur_src,
                        host=host,
                        port=port,
                        label=launchd_label,
                        tmp_dir=tmp_dir,
                    )
                else:
                    rb_unit = render_searxng_direct_systemd_unit(
                        python_bin=cur_py,
                        runner_path=runner_path,
                        settings_path=settings_path,
                        src_dir=cur_src,
                        host=host,
                        port=port,
                        memory_max=memory_max,
                        version=prev_release.name,
                        tmp_dir=tmp_dir,
                    )
            unit_path.write_text(rb_unit, encoding="utf-8")
            if prev_settings is not None:
                settings_path.write_text(prev_settings, encoding="utf-8")
            if prev_runner is not None:
                rb_runner = prev_runner if "TMPDIR" in prev_runner else expected_runner
                runner_path.write_text(rb_runner, encoding="utf-8")
            if os_name == "Darwin":
                try:
                    _launchctl_reload(exec_cmd, os.getuid(), launchd_label, unit_path)
                except Exception:
                    pass
            else:
                exec_cmd(["systemctl", "--user", "daemon-reload"])
                exec_cmd(["systemctl", "--user", "restart", SERVICE_NAME])
            if prev_release != release_dir:
                shutil.rmtree(release_dir, ignore_errors=True)
            return {"status": "rolled_back", "mode": "direct", "commit": commit, "error": str(exc)}
        # Fresh direct install failed: clean up service unit so nothing crash-loops
        try:
            if os_name == "Darwin":
                exec_cmd(["launchctl", "bootout", f"gui/{os.getuid()}/{launchd_label}"])
            else:
                exec_cmd(["systemctl", "--user", "disable", "--now", SERVICE_NAME])
        except Exception:
            pass
        try:
            unit_path.unlink(missing_ok=True)
            if os_name != "Darwin":
                exec_cmd(["systemctl", "--user", "daemon-reload"])
        except Exception:
            pass
        if release_dir.exists():
            shutil.rmtree(release_dir, ignore_errors=True)
        raise


def is_offer_place(home: Path) -> bool:
    """Return True if `home` is an offer place — either unclaimed (`setup.json` present) or claimed (`cloud = true` in `bridge.toml`)."""
    if (home / ".config" / "bipagents" / "setup.json").is_file():
        return True
    cfg_file = home / ".config" / "bipagents" / "bridge.toml"
    try:
        if cfg_file.is_file() and re.search(r"(?m)^\s*cloud\s*=\s*true\b", cfg_file.read_text(encoding="utf-8")):
            return True
    except OSError:
        pass
    return False


SEARCH_OK_STATUSES: Tuple[str, ...] = ("updated", "unchanged", "shared_system", "external_ready")


def _parse_loopback_port(url: str) -> Optional[int]:
    parsed = urllib.parse.urlparse((url or "").strip())
    if parsed.scheme in ("http", "https") and parsed.hostname in ("127.0.0.1", "localhost", "::1") and parsed.port:
        if 1024 <= parsed.port <= 65535:
            return int(parsed.port)
    return None


def account_search_port(home: Path, *, default: int = DEFAULT_PORT) -> int:
    """Resolve the dedicated loopback SearXNG port for `home` (B2: one port per account, never shared across
    non-system Linux accounts):
    1. Offer place (`cloud = true` or `setup.json`): shared server-wide `DEFAULT_PORT` (8888);
    2. A dedicated `[search] url` loopback port in `bridge.toml` (never the old shared default);
    3. Account's own 10-port block from `[bridge] port` (`base + 6`, i.e. `bridge_port + 3`, e.g. 8646 / 9206);
    4. Persisted `<home>/.local/share/bipagents/search/port` file;
    5. Fallback `default` (8888).
    """
    if is_offer_place(home):
        return int(default)
    cfg_file = home / ".config" / "bipagents" / "bridge.toml"
    if cfg_file.is_file():
        try:
            import tomllib
            doc = tomllib.loads(cfg_file.read_text(encoding="utf-8"))
            search_tbl = doc.get("search")
            if isinstance(search_tbl, dict):
                p = _parse_loopback_port(str(search_tbl.get("url") or ""))
                if p is not None and p != DEFAULT_PORT:
                    return p
            bridge_port = doc.get("port")
            if isinstance(bridge_port, int) and 1024 <= bridge_port <= 65500:
                return int(bridge_port) + 3  # Ports.bridge = base+3 -> Ports.search = base+6
        except Exception:
            pass
    port_file = home / ".local" / "share" / "bipagents" / "search" / "port"
    try:
        raw = port_file.read_text(encoding="utf-8").strip()
        p = int(raw)
        if 1024 <= p <= 65535:
            return p
    except (OSError, ValueError):
        pass
    return int(default)


def _pick_free_account_port(host: str, start: int, *, limit: int = 200) -> Optional[int]:
    """Find the first free loopback port starting at `start` (for per-account SearXNG isolation)."""
    for candidate in range(max(1024, int(start)), min(65535, int(start) + limit)):
        if not _port_in_use(host, candidate):
            return candidate
    return None


def _persist_account_search_port(home: Path, install_dir: Path, host: str, port: int, *, dry: bool = False) -> bool:
    """Persist the account's own SearXNG port in `<install_dir>/port` and `[search] url` in `bridge.toml`.
    Returns True if `bridge.toml` was updated."""
    if dry:
        return False
    try:
        install_dir.mkdir(parents=True, exist_ok=True)
        port_file = install_dir / "port"
        port_file.write_text(f"{int(port)}\n", encoding="utf-8")
        os.chmod(port_file, 0o600)
    except OSError:
        pass
    cfg_file = home / ".config" / "bipagents" / "bridge.toml"
    if cfg_file.is_file() and not is_offer_place(home):
        try:
            from . import bridgeconf
            import tomllib
            cfg = tomllib.loads(cfg_file.read_text(encoding="utf-8"))
            current = str(cfg.get("search", {}).get("url") or "").strip().rstrip("/")
            bridge_port = cfg.get("port")
            # An independently configured endpoint belongs to the person.
            managed = {"", f"http://{DEFAULT_HOST}:{DEFAULT_PORT}", f"http://{host}:{port}"}
            if isinstance(bridge_port, int):
                managed.add(f"http://{DEFAULT_HOST}:{bridge_port + 3}")
            if current not in managed:
                return False
            return bridgeconf.set_search_url(cfg_file, f"http://{host}:{int(port)}")
        except Exception:
            pass
    return False


def ensure_local_search(
    home: Path,
    *,
    system_service: Optional[bool] = None,
    dry: bool = False,
    runner: Any = None,
    say: Callable[[str], None] = print,
    host: str = DEFAULT_HOST,
    port: Optional[int] = None,
    memory_max: str = DEFAULT_MEMORY_MAX,
    system_unit: Path = SYSTEM_UNIT_PATH,
    system_install_dir: Path = SYSTEM_INSTALL_DIR,
    pin_path: Path = PIN_FILE,
    runtime: Optional[str] = None,
    run_cmd: Optional[Callable[[List[str]], subprocess.CompletedProcess]] = None,
    verifier: Optional[Callable[[str], Dict[str, object]]] = None,
    health_check: Optional[Callable[[str], bool]] = None,
    probe: Optional[Callable[..., Tuple[Optional[str], Optional[str]]]] = None,
    direct_installer: Optional[Callable[[Path, Dict[str, str]], Tuple[Path, Path]]] = None,
    system_os: Optional[str] = None,
    prefer_direct: bool = False,
) -> Dict[str, object]:
    """Install or update local SearXNG search cleanly across EVERY platform & case (Alex 11/12):

    1. Offer server (Linux root / `--system`): one system-wide Podman `bipagents-search.service` shared by all places;
    2. Offer place (non-root on offer server): reuses the shared server-wide service without duplicating;
    3. Self-hosted Linux with working rootless Podman: per-account user-level Podman `bipagents-search.service`;
    4. macOS OR Linux without Podman / broken rootless Podman: per-account container-free direct Python-venv SearXNG
       (pinned commit, 5 engines, JSON-only, UI 404, 1 process, loopback-only, zero logs, FR/EN verified & rollback);
    5. Clean degradation with a clear message if even direct SearXNG cannot start (e.g. no systemd user bus).
    """
    os_name = system_os or platform.system()
    if os_name not in ("Linux", "Darwin"):
        msg = (
            "Local web search (SearXNG) runs on Linux and macOS; on this OS, configure a search API key "
            "(BRAVE_API_KEY, TAVILY_API_KEY, etc.) in your agent profile if you use web_search."
        )
        say(msg)
        return {"status": "skipped", "reason": "unsupported_os", "message": msg}

    is_system = (os_name == "Linux") and ((os.geteuid() == 0) if system_service is None else system_service)
    explicit_port = port is not None
    check_health = health_check or _endpoint_healthy
    user_unit = (
        home / "Library" / "LaunchAgents" / f"{MACOS_LAUNCHD_LABEL}.plist"
        if os_name == "Darwin"
        else home / ".config" / "systemd" / "user" / SERVICE_NAME
    )

    # Multi-seat offer server (D1): if root already installed the shared server-wide service, places reuse it AND
    # stop/remove any leftover place-owned user unit (e.g. from an earlier pre-test or manual run) so it never squats
    # on 127.0.0.1:8888 or competes with the server-wide service.
    def _is_offer_place() -> bool:
        return is_offer_place(home)

    def _cleanup_leftover_user_unit() -> bool:
        if os_name != "Linux" or not user_unit.exists():
            return False
        exec_u = run_cmd or (lambda argv: subprocess.run(argv, check=False, capture_output=True, text=True))
        if not dry and not bool(getattr(runner, "dry", False)):
            try:
                exec_u(["systemctl", "--user", "disable", "--now", SERVICE_NAME])
            except Exception:
                pass
            try:
                user_unit.unlink(missing_ok=True)
            except OSError:
                pass
            try:
                exec_u(["systemctl", "--user", "daemon-reload"])
            except Exception:
                pass
        elif runner is not None and hasattr(runner, "log"):
            runner.log.append(f"systemctl --user disable --now {SERVICE_NAME}")
            runner.log.append(f"rm {user_unit}")
        return True

    shared_port = int(port) if explicit_port else DEFAULT_PORT
    shared_url = f"http://{host}:{shared_port}"
    if os_name == "Linux" and not is_system:
        if system_unit.exists():
            cleaned = _cleanup_leftover_user_unit()
            issue = ""
            if _is_offer_place():
                # No per-place server: both the actual unit and usable JSON results are required
                # before changing its engine. A 200 on port 8888 alone could be another service.
                try:
                    _verify_system_search(system_unit, shared_url, verifier or verify_searxng_endpoint, run_cmd)
                    healthy = True
                except Exception as exc:
                    issue = _failure_stage(exc)
                    healthy = False
            else:
                healthy = check_health(shared_url)
            if healthy:
                note = " (removed leftover user search unit)" if cleaned else ""
                msg = f"Using server-wide local search (SearXNG at {shared_url}){note}."
                say(msg)
                return {"status": "shared_system", "url": shared_url, "port": shared_port, "cleaned_user_unit": cleaned, "message": msg}
            msg = (
                f"Server-wide local search unit ({system_unit}) is installed but not answering at {shared_url} yet; "
                "leaving it to the server administrator (run `sudo bipagents search ensure --system`)."
            )
            say(msg)
            return {"status": "shared_system_unhealthy", "url": shared_url, "port": shared_port,
                    "cleaned_user_unit": cleaned, "message": msg, "issue": issue}
        if _is_offer_place():
            # D1: an offer place must NEVER install its own SearXNG; the server-wide service must be installed by root
            # (seat-agent.py `prepare_shared` / `prepare_pretest`).
            msg = (
                f"Server-wide local search unit ({system_unit}) is missing on this offer server; "
                "an offer place must not start its own SearXNG (run `sudo bipagents search ensure --system`)."
            )
            say(msg)
            return {"status": "failed", "reason": "shared_system_missing", "url": shared_url, "port": shared_port,
                    "message": msg, "issue": _missing_reason()}

    # B2: per-account loopback port for self-hosted / family installs (NEVER share port 8888 across accounts).
    resolved_port = int(port) if explicit_port else (DEFAULT_PORT if is_system else account_search_port(home))
    base_url = f"http://{host}:{resolved_port}"

    # N2 & B2 (Linux AND macOS):
    # - When a specific port is explicitly requested, never overwrite a service already listening on that port.
    # - For automatic per-account port assignment (`not explicit_port`), NEVER adopt another account's SearXNG:
    #   if another account's SearXNG is already listening on `resolved_port`, pick a distinct free port for THIS account!
    #   If a non-SearXNG program (e.g. Jupyter) occupies `resolved_port`, refuse with `port_in_use`.
    if not is_system and not user_unit.exists():
        if explicit_port:
            if health_check is not None:
                if check_health(base_url):
                    msg = f"Local search already running at {base_url}; keeping existing service."
                    say(msg)
                    return {"status": "external_ready", "url": base_url, "port": resolved_port, "message": msg}
            elif _port_in_use(host, resolved_port):
                if _endpoint_healthy(base_url):
                    msg = f"Local search already running at {base_url}; keeping existing service."
                    say(msg)
                    return {"status": "external_ready", "url": base_url, "port": resolved_port, "message": msg}
                msg = (
                    f"Another service is already listening on {host}:{resolved_port}; "
                    "not installing a competing local search service."
                )
                say(msg)
                return {"status": "port_in_use", "url": base_url, "port": resolved_port, "message": msg}
        else:
            other_searxng = (health_check is not None and check_health(base_url)) or (
                health_check is None and _port_in_use(host, resolved_port) and _endpoint_healthy(base_url)
            )
            if other_searxng:
                # B2: another account's SearXNG owns `resolved_port` — allocate a fresh port for THIS account!
                alt = _pick_free_account_port(host, resolved_port + 1)
                if alt is None:
                    msg = f"No free loopback port available for this account's local search (starting at {resolved_port + 1})."
                    say(msg)
                    return {"status": "port_in_use", "url": base_url, "port": resolved_port, "message": msg}
                resolved_port = alt
                base_url = f"http://{host}:{resolved_port}"
            elif health_check is None and _port_in_use(host, resolved_port):
                msg = (
                    f"Another service is already listening on {host}:{resolved_port}; "
                    "not installing a competing local search service."
                )
                say(msg)
                return {"status": "port_in_use", "url": base_url, "port": resolved_port, "message": msg}

    port = resolved_port

    is_dry = dry or bool(getattr(runner, "dry", False))
    install_dir = system_install_dir if is_system else (home / ".local" / "share" / "bipagents" / "search")
    unit_path = system_unit if is_system else user_unit

    if is_dry:
        pin = load_searxng_pin(pin_path)
        use_direct_dry = (os_name == "Darwin") or prefer_direct or (not is_system and not (runtime or shutil.which("podman")))
        if use_direct_dry:
            if runner is not None and hasattr(runner, "log"):
                runner.log.append(f"install direct SearXNG {pin['git_commit'][:12]} in {install_dir}")
                runner.log.append(f"write {install_dir / 'settings.yml'} (5 engines, JSON-only)")
                runner.log.append(f"write {unit_path}")
            msg = f"Would install direct local search (SearXNG {pin['version'] or pin['git_commit'][:12]}, no container) at {base_url}."
        else:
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

    def _run_direct(fallback_note: str = "") -> Dict[str, object]:
        # On Linux, verify systemd user session is reachable before trying to install a user unit
        if os_name == "Linux" and run_cmd is None:
            sc = subprocess.run(["systemctl", "--user", "show-environment"], check=False, capture_output=True, text=True, timeout=10)
            if sc.returncode != 0:
                detail = ((sc.stderr or sc.stdout or "").strip().splitlines() or ["unavailable"])[-1][:160]
                msg = (
                    f"Local web search (SearXNG) was not started: systemd user session is unavailable ({detail}). "
                    "Enable linger (`loginctl enable-linger`) and run `bipagents search ensure`."
                )
                say(msg)
                return {"status": "skipped", "reason": "systemd_unavailable", "detail": detail, "message": msg}
        try:
            res = ensure_searxng_direct(
                install_dir=install_dir,
                unit_path=unit_path,
                host=host,
                port=port,
                memory_max=memory_max,
                pin_path=pin_path,
                system_os=os_name,
                run_cmd=run_cmd,
                installer=direct_installer,
                verifier=verifier,
            )
        except Exception as exc:
            detail = str(exc)
            if isinstance(exc, subprocess.CalledProcessError):
                stderr_lines = (exc.stderr or "").strip().splitlines()
                if stderr_lines:
                    detail = f"{detail} ({stderr_lines[-1][:160]})"
            msg = (
                f"Direct local web search (SearXNG) could not start ({detail}). "
                "Agents still work; check Python/git/network and run `bipagents search ensure`, "
                "or configure a search API key in your agent profile."
            )
            say(msg)
            return {"status": "failed", "mode": "direct", "error": detail, "message": msg}
        status = res.get("status")
        if status in ("updated", "unchanged") and not is_system:
            res["config_changed"] = _persist_account_search_port(home, install_dir, host, port, dry=is_dry)
        res.setdefault("url", base_url)
        res.setdefault("port", int(port))
        if status == "updated":
            via = f"direct Python ({fallback_note})" if fallback_note else "direct Python"
            msg = f"Local search ({via}, SearXNG {res.get('version') or res.get('commit', '')[:12]}) ready and verified (FR/EN)."
            say(msg)
            res["message"] = msg
        elif status == "rolled_back":
            msg = f"Direct local search update failed verification ({res.get('error')}): kept previous working version."
            say(msg)
            res["message"] = msg
        elif status == "unchanged":
            res["message"] = f"Local search (direct SearXNG {res.get('version') or res.get('commit', '')[:12]}) already up to date."
        return res

    # macOS or explicit direct mode -> direct container-free SearXNG!
    if os_name == "Darwin" or (prefer_direct and not is_system):
        return _run_direct()

    # Linux: try Podman first; if Podman is absent or broken for a non-root user, fall back automatically to direct SearXNG!
    probe_fn = probe or probe_runtime
    report_host = is_system and system_unit == SYSTEM_UNIT_PATH and os.geteuid() == 0
    rt, reason = probe_fn(runtime, system_service=is_system, run_cmd=run_cmd)
    if not rt:
        if report_host:
            _host_failure("Podman or systemd unavailable")
        if not is_system and reason and "systemd" not in reason.lower():
            return _run_direct(fallback_note="no container")
        msg = (
            f"Local web search (SearXNG) was not started: {reason}. "
            "Install and enable Podman or Python 3.10+ and run `bipagents search ensure`."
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
        # Broken rootless Podman (e.g. missing subuid/subgid failing on `podman pull`) -> automatic direct SearXNG!
        if report_host:
            _host_failure(_failure_stage(exc))
        if not is_system and isinstance(exc, subprocess.CalledProcessError) and exc.cmd and "podman" in str(exc.cmd[0]):
            return _run_direct(fallback_note="rootless podman unavailable")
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
    if report_host:
        _host_failure("" if status in ("updated", "unchanged") else "verification failed; restored previous service")
    if status in ("updated", "unchanged") and not is_system:
        res["config_changed"] = _persist_account_search_port(home, install_dir, host, port, dry=is_dry)
    res.setdefault("url", base_url)
    res.setdefault("port", int(port))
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
    for name in ("existing-hermes.json", "hermes.json"):
        record = home / ".config" / "bipagents" / name
        try:
            if json.loads(record.read_text(encoding="utf-8")).get("preexisting"):
                return True
        except (OSError, ValueError):
            continue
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
    port: Optional[int] = None,
    dry: bool = False,
    runner: Any = None,
    require_healthy: bool = False,
    health_check: Optional[Callable[[str], bool]] = None,
) -> int:
    """Configure every managed Hermes profile to use local SearXNG with zero keyless fallback.

    - Writes `web.keyless_fallback: false` and `web.keyless_rescue: false` in `config.yaml` so Hermes NEVER falls
      back to anonymous third-party services (`_KEYLESS_RING` / `keyless_mcp`: Exa, Parallel, Firecrawl, Keenable).
    - Sets `SEARXNG_URL=http://<host>:<port>` in `.env` ONLY when the profile has no user search API key
      (`USER_SEARCH_KEY_ENVS`), no custom `SEARXNG_URL`, and no explicit `web.backend` / `web.search_backend`.
    - When `require_healthy=True` (N5), verifies the local SearXNG endpoint actually responds before writing
      `SEARXNG_URL` so a failed/unstarted SearXNG never breaks existing 1.2 search.
    - If a user added their own search key (e.g. `BRAVE_SEARCH_API_KEY`) alongside our loopback `SEARXNG_URL`,
      removes the auto-written loopback `SEARXNG_URL` so the person's own choice wins.
    - Never touches a preexisting personal Hermes (`hermes.json` `preexisting: true`).
    """
    resolved_port = (
        int(port)
        if port is not None
        else (DEFAULT_PORT if (SYSTEM_UNIT_PATH.exists() or is_offer_place(home)) else account_search_port(home))
    )
    _check_loopback_and_port(host, resolved_port)
    if _is_preexisting_hermes(home):
        return 0
    target_url = f"http://{host}:{resolved_port}"
    if require_healthy and not dry:
        check_fn = health_check or _endpoint_healthy
        if not check_fn(target_url):
            return 0
    import yaml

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

        is_auto_loopback = (
            existing_searxng.rstrip("/") in (default_loopback, target_url.rstrip("/"))
        )
        new_env: Optional[str] = None
        if has_user_key or explicit_backend:
            if is_auto_loopback:
                kept = [
                    ln for ln in raw_env.splitlines()
                    if not (ln.strip()[7:].strip() if ln.strip().startswith("export ") else ln.strip()).startswith("SEARXNG_URL=")
                ]
                new_env = ("\n".join(kept) + "\n") if kept else ""
        elif not existing_searxng or (is_auto_loopback and existing_searxng.rstrip("/") != target_url.rstrip("/")):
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


def follow_pinned_searxng_result(home: Path, say: Callable[[str], None] = lambda _: None) -> Dict[str, object]:
    """Called by normal place updates (`upgrade.py`): installs or updates SearXNG and returns its structured result."""
    return ensure_local_search(home, system_service=False, say=say)


def follow_pinned_searxng(home: Path, say: Callable[[str], None] = print) -> Optional[str]:
    """Called by normal place updates (`upgrade.py`): installs or updates SearXNG and keeps Hermes aligned."""
    res = follow_pinned_searxng_result(home, say=say)
    if res.get("status") in ("updated", "rolled_back", "skipped", "failed", "port_in_use", "shared_system_unhealthy"):
        return str(res.get("message") or "")
    return None


def main(argv: Optional[List[str]] = None) -> int:
    """CLI entry point: `python3 -m bipinstall.search ensure [--system] [--dry-run] [--strict]`."""
    parser = argparse.ArgumentParser(prog="bipagents search", description="Manage local SearXNG web search.")
    sub = parser.add_subparsers(dest="cmd", required=True)
    p_ens = sub.add_parser("ensure", help="Install or update local SearXNG (1-process JSON-only, pinned digest).")
    p_ens.add_argument("--system", action="store_true", help="Install/update the server-wide systemd unit (root).")
    p_ens.add_argument("--user", action="store_true", help="Install/update the current user's systemd/launchd unit.")
    p_ens.add_argument("--direct", action="store_true", help="Run container-free Python-venv SearXNG directly.")
    p_ens.add_argument("--dry-run", action="store_true", help="Print what would be done without changing anything.")
    p_ens.add_argument("--strict", action="store_true", help="Return non-zero if SearXNG is skipped or fails.")
    p_ens.add_argument("--host", default=DEFAULT_HOST)
    p_ens.add_argument("--port", type=int, default=None)
    args = parser.parse_args(argv)

    if args.cmd == "ensure":
        sys_svc: Optional[bool] = True if args.system else (False if args.user else None)
        res = ensure_local_search(
            Path.home(),
            system_service=sys_svc,
            dry=args.dry_run,
            host=args.host,
            port=args.port,
            prefer_direct=args.direct,
        )
        # A 1.2.2 host invokes the new checkout without --strict. Both successful
        # service outcomes already ran verify_searxng_endpoint (healthz, HTML blocked, FR+EN).
        if args.system and not args.dry_run:
            if res.get("status") not in ("updated", "unchanged"):
                return 1
        if args.strict and not args.dry_run and res.get("status") not in SEARCH_OK_STATUSES:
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
