"""One's own Hermes into a place of the all-included offer: the agents a person already has on a computer (with
BipAgents, or a Hermes alone) replace the place's, with their memory, conversations, skills, routines and files. The
place keeps what makes it a place: its door and certificate, its bridge key (the phones paired with it keep working),
its backups, and the offer's model (its AI credit) and sandbox for every agent.

The app asks the place's bridge for a one-time code (bridge-rs/src/place_import.rs: an hour, one use) and shows

    bipagents send <address> <code>                                     a computer with BipAgents
    curl -fsSL …/install.sh | bash -s -- send <address> <code>          a Hermes alone

The computer and the place prove to each other they know the code (HMACs over a nonce, the place's certificate
fingerprint and its challenge), then the export (moving.py's, sealed with the code) goes over a connection pinned to
that certificate. Nothing goes through Kerfy Studio. The bridge then runs `bipinstall import-place` in a unit of its
own (restarting the bridge must not stop it): the place's agents set aside, the export's put in their place and
adjusted to this server, the place's own settings put back; on a failure, the place as it was.

The app of a computer with BipAgents does it without typing anything: it gives the code to that computer's bridge
(bridge-rs/src/send_to_place.rs), which runs `bipinstall send <address> --from-app <id>`, the code on its input.

    ~/.local/state/bipagents/send.json      that send as the app shows it (the computer's)
    ~/.local/state/bipagents/import/        the archive, its passphrase, progress.json (what the app shows), and
                                            while it runs the export unpacked (in/) and the place's agents (aside/)
"""
from __future__ import annotations

import argparse
import contextlib
import errno
import hashlib
import hmac
import json
import os
import re
import secrets
import shutil
import signal
import sqlite3
import ssl
import stat
import sys
import tempfile
import time
from pathlib import Path
from typing import Any, Callable, Dict, Iterator, List, Optional, Tuple

from . import bridgeconf, drain, hermes, moving, safe_archive, ui, vault_keys
from .existing import profile_label, read_env, read_yaml
from .souls import RESERVED_PROFILES
from .sealed import SealedError

IMPORT_CONTEXT = "bipagents-import-v1"
UPLOAD_CONTEXT = "bipagents-import-upload-v1"
ALPHABET = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"   # Crockford's: no I, L, O or U to misread
CODE_LENGTH = 16                                # 80 bits: no guessing, even offline from a proof
# The main profile (a Hermes alone's, or the agent a BipAgents install serves at its hub's root) as one of the place's
# agents: its own id when Hermes takes it as a profile name, else this one (never « hermes »: Hermes v0.23.1 refuses
# it, hermes_cli/profiles.py _RESERVED_NAMES; the lab's send of 19/11 lost the main profile that way).
ROOT_AGENT = "perso"
PROFILE_ID = re.compile(r"[a-z0-9][a-z0-9_-]{0,63}")   # Hermes' PROFILE_ID_RE (hermes_constants.py)
FOLDER = moving.PLACE_IMPORT
STEPS = ("Opening your export", "Putting your agents in", "Adjusting them to this server", "Restarting your agents")
MODEL_KEYS = ("OPENROUTER_API_KEY", "CUSTOM_MODEL_API_KEY")   # the offer's model key (bridge-rs/src/cloud_setup.rs)
HUB_SERVER = ("API_SERVER_ENABLED", "API_SERVER_HOST", "API_SERVER_PORT")
# The place's own in its data folder (with its door's certificate), never the export's: its bridge's programs
# (rustbridge.py BINARIES, bridge/<key>/: the running bridge's, for this server's processor; exports don't carry them),
# its voices (fetched for its own voice engine: voices.py, pocketunit.py), its web search (search.py), the keys of the
# person's devices for this door and its link to their account (device_keys.rs, home_link.rs), the offer's models and
# migrations.json (what its installer did to its own settings, the hub and bridge.toml's machine part, which the send
# keeps: every migration's target). Never sent either (`ForPlace.skipped`).
PLACE_DATA = {"sleep.json", "bridge", "voices", "search", "device-keys.json", "retired-keys.json", "home-link",
              "offer-catalogue.json", "migrations.json"}


SEND_STATE = Path(".local/state/bipagents/send.json")   # and send.lock, held while a send the app asked for runs
SILENCE = 3600   # a place that has the export and says nothing for that long: the agents run on the computer again
FOLLOWER = "bipagents-send"   # what asks it again after this computer restarted (a Mac's: MAC_FOLLOWER)
MAC_FOLLOWER = "io.github.bipagents.send"


class PlaceError(Exception):
    """Safe to show. `reason`: the same for the apps, which say it in their language."""

    def __init__(self, text: str, reason: str = "failed"):
        super().__init__(text)
        self.reason = reason


def say(text: str = "") -> None:
    print(text, flush=True)


def normalize_code(code: str) -> str:
    table = str.maketrans({"O": "0", "I": "1", "L": "1"})
    return "".join(c for c in code.upper().translate(table) if c in ALPHABET)


def proof(code: str, *parts: str) -> str:
    """What proves the code without showing it (the bridge's place_import.proof, the same)."""
    return hmac.new(normalize_code(code).encode(), "\n".join(parts).encode(), hashlib.sha256).hexdigest()


# -- the computer: what it sends, and how ------------------------------------------------------------------------------

class ForPlace(moving.Inventory):
    """A BipAgents install as a place takes it: the agents its hub serves. One in a space of its own, or set up by
    hand (its own container), stays here (a place has neither)."""

    def skipped(self, path: Path) -> bool:
        return (moving._relative(path, self.spaces_root) is not None or super().skipped(path)
                or (moving._relative(path, self.data_dir) or ("",))[0] in PLACE_DATA)

    def roots(self) -> Dict[str, Path]:
        return {name: path for name, path in super().roots().items() if path != self.spaces_root}

    def brought(self) -> Tuple[List[str], Optional[str]]:
        return brought(self.toml)

    def left_out(self) -> List[str]:
        keep, _ = self.brought()
        return [str(t.get("display_name") or n) for n, t in self.agents().items() if n not in keep]

    def names(self) -> List[str]:
        keep, _ = self.brought()
        return [str(t.get("display_name") or n) for n, t in self.agents().items() if n in keep]


def brought(toml: Dict[str, Any]) -> Tuple[List[str], Optional[str]]:
    """The agents of a bridge config a place takes (those its hub serves, not in a space of their own), and the one
    served at the hub's root (an existing Hermes' main profile), if any."""
    hub = str((toml.get("hermes") or {}).get("hub_url") or "").rstrip("/")
    keep, main = [], None
    for name, table in (toml.get("agents") or {}).items():
        if not isinstance(table, dict) or table.get("space") or not hub:
            continue
        url = str(table.get("hermes_url") or "").rstrip("/")
        if url == hub and main is None:
            keep.append(name)
            main = name
        elif url.startswith(hub + "/p/"):
            keep.append(name)
    return keep, main


class LoneHermes(moving.Inventory):
    """A Hermes without BipAgents: its home only (every profile, their memory, conversations, skills, routines)."""

    def __init__(self, hermes_home: Path, home: Path):
        super().__init__(hermes_home / "config.yaml", {"hermes": {"home": str(hermes_home)}}, home)

    def agents(self) -> Dict[str, Dict[str, Any]]:
        return {}

    def hermes_homes(self) -> List[Path]:
        return [self.hermes_home]

    def roots(self) -> Dict[str, Path]:
        return {"hermes": self.hermes_home}

    def ports(self) -> Dict[str, int]:
        port = read_env(self.hermes_home / ".env").get("API_SERVER_PORT", "")
        return {"hub": int(port) if port.isdigit() else 8642, "bridge": 0, "lan": 0, "desk": 0}

    def profiles(self) -> List[str]:
        root = self.hermes_home / "profiles"
        return sorted(p.name for p in root.iterdir() if (p / "config.yaml").is_file()) if root.is_dir() else []

    def names(self) -> List[str]:
        return [profile_label(hermes.HUB_PROFILE)] + [profile_label(p) for p in self.profiles()]


def what_to_send(config: Optional[str], home: Path) -> moving.Inventory:
    from .family import CONFIG_CANDIDATES
    for raw in ([config] if config else []) + [os.environ.get("BRIDGE_CONFIG", "")] + list(CONFIG_CANDIDATES):
        if raw and Path(raw).expanduser().is_file():
            inv = moving.read_inventory(Path(raw).expanduser(), home)
            return ForPlace(inv.config, inv.toml, inv.home)
    hub = hermes.hermes_home()
    if (hub / "config.yaml").is_file():
        return LoneHermes(hub, home)
    raise PlaceError("there is no Hermes here to send (neither BipAgents nor ~/.hermes)")


def parse_address(text: str) -> Tuple[str, int]:
    text = text.strip().removeprefix("https://").split("/", 1)[0]
    host, _, port = text.rpartition(":") if text.count(":") == 1 else (text, "", "443")
    if not host or not port.isdigit():
        raise PlaceError(f"{text}: an address as the app shows it (e.g. 203.0.113.7:8701)")
    return host, int(port)


def pinned(pem: str) -> ssl.SSLContext:
    """A TLS context trusting this one certificate, whatever names it carries (the code proved it is the place's)."""
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    context.check_hostname = False
    context.load_verify_locations(cadata=pem)
    context.verify_flags |= ssl.VERIFY_X509_PARTIAL_CHAIN
    context.verify_flags &= ~ssl.VERIFY_X509_STRICT
    return context


def hello(host: str, port: int, code: str, client: Any = None) -> Dict[str, Any]:
    """The place's answer to the code, proved: its certificate's fingerprint, and a challenge for the upload with the
    room it has (`room`), or once the code has served, what became of the export (`state`)."""
    import httpx
    nonce = secrets.token_hex(16)
    try:
        if client is None:
            with httpx.Client(verify=False, timeout=20) as plain:   # nothing secret goes on it; the answer is proved
                resp = plain.get(f"https://{host}:{port}/v1/import/hello", params={"nonce": nonce})
        else:
            resp = client.get(f"https://{host}:{port}/v1/import/hello", params={"nonce": nonce})
    except httpx.HTTPError as exc:
        raise PlaceError(f"the place doesn't answer at {host}:{port}", "unreachable") from exc
    if resp.status_code == 404:
        raise PlaceError("this place waits for nothing: ask the app for a new code (each lasts an hour)", "code")
    if resp.status_code == 429:
        raise PlaceError("too many wrong tries: wait a few minutes", "unreachable")
    if resp.status_code != 200:
        raise PlaceError(f"the place answered {resp.status_code}", "unreachable")
    data = resp.json()
    parts = [str(data.get(k) or "") for k in ("fingerprint", "challenge", "state") if k != "state" or data.get(k)]
    if not hmac.compare_digest(proof(code, IMPORT_CONTEXT, nonce, *parts), str(data.get("proof") or "")):
        raise PlaceError("this code isn't this place's: check both, or ask the app for a new one", "code")
    return data


def meet(host: str, port: int, code: str, client: Any = None,
         certificate: Optional[Callable[[str, int], str]] = None) -> Tuple[str, str, str]:
    """The place proves it holds the code and which certificate is its own. Returns (fingerprint, a one-time
    challenge for the upload, the certificate)."""
    data = hello(host, port, code, client)
    if data.get("state"):
        raise PlaceError("this code has already served: ask the app for a new one", "code")
    if "room" not in data:   # before 1.3.3 it never says how it went
        raise PlaceError("your place has to be updated first: try again later", "old_place")
    fingerprint, challenge = str(data.get("fingerprint") or ""), str(data.get("challenge") or "")
    pem = (certificate or (lambda h, p: ssl.get_server_certificate((h, p), timeout=20)))(host, port)
    if hashlib.sha256(ssl.PEM_cert_to_DER_cert(pem)).hexdigest() != fingerprint.lower():
        raise PlaceError("the place's certificate isn't the one it proved: nothing sent", "unreachable")
    return fingerprint, challenge, pem


def outcome(host: str, port: int, code: str, wait: float, ended: bool = True, client: Any = None) -> str:
    """What became of the export once sent, asked until the place says nothing for `wait` seconds (its bridge restarts
    meanwhile): « done » or « failed » (`ended`: « importing » is waited out), « waiting » when the place never had it
    whole, "" when it doesn't say, or has another code since."""
    deadline = time.monotonic() + wait
    while True:
        try:
            state = str(hello(host, port, code, client).get("state") or "waiting")
            if state != "importing" or not ended:
                return state
            deadline = time.monotonic() + wait
        except PlaceError as exc:
            if ended and exc.reason == "code":
                return ""
        except (OSError, ValueError):
            pass
        if time.monotonic() >= deadline:
            return ""
        time.sleep(3)


NO_ROOM_THERE = "not enough room left on the place's server for this export"


def upload(host: str, port: int, pem: str, code: str, challenge: str, archive: Path, client: Any = None) -> Dict:
    import httpx
    size = archive.stat().st_size

    def chunks():
        sent, shown = 0, -1
        with open(archive, "rb") as handle:
            while chunk := handle.read(1 << 20):
                sent += len(chunk)
                if sent * 20 // max(size, 1) != shown:
                    shown = sent * 20 // max(size, 1)
                    print(f"\r  {sent * 100 // max(size, 1)} % ({sent / 2**20:.0f} MB)", end="", flush=True)
                yield chunk
        print(flush=True)

    headers = {"Content-Type": "application/octet-stream", "Content-Length": str(size),
               "X-Import-Challenge": challenge, "X-Import-Proof": proof(code, UPLOAD_CONTEXT, challenge, str(size))}
    url = f"https://{host}:{port}/v1/import/archive"
    try:
        if client is None:
            with httpx.Client(verify=pinned(pem), timeout=httpx.Timeout(60, write=120, read=600)) as tls:
                resp = tls.put(url, content=chunks(), headers=headers)
        else:
            resp = client.put(url, content=chunks(), headers=headers)
    except httpx.HTTPError as exc:
        if outcome(host, port, code, 60, ended=False, client=client) not in ("", "waiting"):
            return {}   # it has it all: only its answer was lost. Else the agents would run in both places
        raise PlaceError("the sending stopped half-way: run the same command again (the code still works)",
                         "cut") from exc
    if resp.status_code in (401, 403):
        raise PlaceError("the place refused the code (an hour went by?): ask the app for a new one", "code")
    if resp.status_code == 409:
        raise PlaceError("the place is already receiving or putting in an export")
    if resp.status_code == 413:
        raise PlaceError("this export is too big for a place (10 GB at most)", "too_big")
    if resp.status_code == 507:
        raise PlaceError(NO_ROOM_THERE, "place_full")
    if resp.status_code >= 400:
        raise PlaceError(f"the place answered {resp.status_code}")
    return resp.json() if resp.content else {}


def stay_labels(inv: moving.Inventory) -> List[str]:
    """What of the agents to send the place won't take (profile_guard's labels: what would run outside its sandbox),
    said before sending; nothing changes here."""
    from . import profile_guard
    labels: List[str] = []
    for home in [inv.hermes_home]:   # what goes (agents in a space of their own stay here anyway)
        profiles = home / "profiles"
        for folder in [home] + (sorted(p for p in profiles.iterdir() if p.is_dir()) if profiles.is_dir() else []):
            try:
                labels += profile_guard.scan(folder)
            except (OSError, ValueError):   # unreadable: said nothing of it (the import reads it again)
                continue
    return labels


def stays_here(inv: moving.Inventory) -> Optional[str]:
    from . import profile_guard
    return profile_guard.left_out_labels(stay_labels(inv), "en")


class FromApp:
    """A send the app asked this computer's bridge for: each step in SEND_STATE, which the bridge wrote first with this
    run's id. Another id there, or none: called off, seen here before anything stops."""

    def __init__(self, home: Path, run: str):
        self.path, self.run = home / SEND_STATE, run
        self.lock = open(self.path.with_suffix(".lock"), "w")   # noqa: SIM115 - held until this process ends
        import fcntl
        fcntl.flock(self.lock, fcntl.LOCK_EX)   # (one called off may still end its first copy)

    def step(self, state: str, **more: Any) -> None:
        try:
            mine = json.loads(self.path.read_text(encoding="utf-8")).get("id") == self.run
        except (OSError, ValueError):
            mine = False
        if not mine:
            raise PlaceError("called off", "cancelled")
        tmp = self.path.with_suffix(".tmp")
        tmp.write_text(json.dumps({"id": self.run, "state": state, "at": time.time(), **more}), encoding="utf-8")
        os.replace(tmp, self.path)


def weight(inv: moving.Inventory) -> int:
    """The bytes an export for a place reads."""
    total = 0
    for name, root in inv.roots().items():
        for folder, dirs, files in os.walk(root) if name in moving.PLACE_ROOTS else ():
            dirs[:] = [d for d in dirs if not inv.skipped(Path(folder, d))]
            for path in (Path(folder, f) for f in files):
                with contextlib.suppress(OSError):   # gone meanwhile
                    total += 0 if inv.skipped(path) else path.lstat().st_size
    return total


def at_boot(runner: hermes.Runner, home: Path, on: bool) -> None:
    """A place still has to say how it went: if this computer restarts meanwhile, `send --follow` asks it (`settle`)."""
    from . import stack
    from .__main__ import INSTALLER_PYTHON
    program, env = [str(INSTALLER_PYTHON), "-m", "bipinstall", "send", "--follow"], {"PYTHONPATH": str(moving.REPO / "installer")}
    mac = sys.platform == "darwin"
    if mac:   # read at the next login
        path = home / "Library" / "LaunchAgents" / f"{MAC_FOLLOWER}.plist"
        text = stack.launchd_plist(MAC_FOLLOWER, program, moving.REPO, env, Path("/dev/null"), keep_alive=False)
    else:
        path = home / ".config" / "systemd" / "user" / f"{FOLLOWER}.service"
        text = stack.systemd_unit("BipAgents: a send to a place followed to its end", program, moving.REPO, env)
    if on and not runner.dry:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
    if not mac:
        runner.run(["systemctl", "--user", "enable" if on else "disable", FOLLOWER], check=False)
    if not on and not runner.dry:
        path.unlink(missing_ok=True)


def settle(runner: hermes.Runner, home: Path) -> None:
    """The end of a send the place has whole, here or after this computer restarted: the agents stay stopped here once
    the place has put them in; anything else, they start again here."""
    record = home / ".config" / "bipagents" / moving.MOVED
    try:
        noted = json.loads(record.read_text(encoding="utf-8"))
        there = noted.pop("follow")
    except (OSError, ValueError, KeyError):   # settled already, or started again by hand
        noted = there = None
    state = outcome(*there, SILENCE) if there else "done"
    if state != "done":
        moving.resume(runner, home)
    elif there and record.exists():
        record.write_text(json.dumps(noted, indent=2) + "\n", encoding="utf-8")
    at_boot(runner, home, False)
    if state == "failed":
        raise PlaceError("your place couldn't put them in and is as it was: your agents run here again", "place_failed")
    if state != "done":
        raise PlaceError("your place didn't say it has them: your agents run here again")


def deliver(inv: moving.Inventory, host: str, port: int, code: str, runner: hermes.Runner, home: Path, keep: bool,
            step: Callable[..., None] = lambda state, **more: None) -> bool:
    """The export made and sent. Without `keep`, the agents here stop for it: after a first copy made while they run
    (what would fail, fails there: a database that can't be copied, no room here or on the place, a code withdrawn),
    and for good only once the place has it all. Whatever fails before, they start again here; the place failing to put
    them in too. Returns whether they are stopped here."""
    from .detect import detect
    machine, lone = detect(), isinstance(inv, LoneHermes)
    found = [] if keep else [("hermes", "gateway")] if lone else moving.services(home, machine.system)
    extra = {"for_place": True, "lone": lone, "left_out": [] if lone else inv.left_out()}   # type: ignore[attr-defined]
    scratch = Path(tempfile.mkdtemp(prefix=".bipagents-send-", dir=home))   # next to the files: the same disk
    out, stopped = scratch / "export.bipagents", False
    try:
        say("Copying your agents (encrypted with the code)…")
        total, shown = max(weight(inv), 1), [0]

        def said(size: int) -> None:   # the first fifth of the way (the place says the rest: place_import.rs)
            if (percent := min(20, 20 * size // total)) != shown[0]:
                shown[0] = percent
                step("preparing", percent=percent)
        _, tally = moving.export(inv, out, code, machine, extra=extra, said=said)
        if out.stat().st_size > hello(host, port, code).get("room", out.stat().st_size):
            raise PlaceError(NO_ROOM_THERE, "place_full")
        if found:
            say("Stopping them here and copying what changed since…")
            step("copying")
            if not lone:
                drain.until_quiet(inv.config, seconds=60)   # an answer going on ends first
            stopped = True
            moving.stop(runner, found, home, for_good=False)
            _, tally = moving.export(inv, out, code, machine, extra=extra)
        say(ui.done(f"{tally.files} files, {out.stat().st_size / 2**20:.0f} MB to send."))
        _, challenge, pem = meet(host, port, code)
        step("sending")
        say("Sending them to your place…")
        upload(host, port, pem, code, challenge, out)
        if found:
            at_boot(runner, home, True)
            moving.stop(runner, found, home, follow=[host, port, code])   # the code has served: it only asks now
    except BaseException:
        if stopped:
            moving.resume(runner, home, found)
        say(ui.note("Nothing was sent: " + ("your agents run here again." if stopped else "your place is as it was.")))
        raise
    finally:
        shutil.rmtree(scratch, ignore_errors=True)
    if not found:
        return False
    say("Sent. Your place is putting your agents in (a few minutes; the app shows it too)…")
    step("importing")
    settle(runner, home)
    return True


def send_main(argv: List[str]) -> int:
    from .__main__ import ask, yes

    parser = argparse.ArgumentParser(prog="bipinstall send", description="Send this computer's agents (BipAgents, or "
                                     "a Hermes alone) to your place of the all-included offer, with the code its app "
                                     "shows: they replace the place's agents")
    parser.add_argument("address", nargs="?", help="the place's address, as the app shows it (e.g. 203.0.113.7:8701)")
    parser.add_argument("code", nargs="?", default="", help="the one-time code the app shows")
    parser.add_argument("--keep", action="store_true", help="keep the agents running here too (by default they stop "
                        "here once sent: no routine runs twice, no bot answers twice; `bipagents resume` restarts them)")
    parser.add_argument("--yes", action="store_true", help="no questions")
    parser.add_argument("--config", help="the bridge's config (default: found)")
    parser.add_argument("--plan", action="store_true", help="only what would go and stay, as JSON")
    parser.add_argument("--from-app", metavar="ID", help=argparse.SUPPRESS)   # the bridge's: the code on the input
    parser.add_argument("--back", action="store_true", help=argparse.SUPPRESS)   # after it, however it ended
    parser.add_argument("--follow", action="store_true", help=argparse.SUPPRESS)   # after a restart (at_boot)
    args = parser.parse_args(argv)
    home, runner = Path.home(), hermes.Runner()
    if args.back:   # killed while its services were stopped for the copy: they start again
        if not (home / ".config" / "bipagents" / moving.MOVED).exists():
            from .detect import detect
            moving.resume(runner, home, moving.services(home, detect().system))
        elif (home / ".config" / "systemd" / "user" / f"{FOLLOWER}.service").exists():   # killed later: still followed
            runner.run(["systemctl", "--user", "start", FOLLOWER], check=False)
        return 0
    if args.follow:
        with contextlib.suppress(OSError, ValueError):
            going = json.loads((home / SEND_STATE).read_text(encoding="utf-8"))
            args.from_app = going["id"] if going.get("state") in ("sending", "importing") else None
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))   # stopped: `deliver` puts back what it stopped
    app = FromApp(home, args.from_app) if args.from_app else None
    code = normalize_code(sys.stdin.readline() if app and not args.follow else args.code)
    try:
        if args.follow:
            settle(runner, home)
            if app:
                app.step("done")
            return 0
        inv = what_to_send(args.config, home)
        lone = isinstance(inv, LoneHermes)
        left = [] if lone else inv.left_out()   # type: ignore[attr-defined]
        if args.plan:
            say(json.dumps({"agents": inv.names(), "left_out": left, "left_out_code": sorted(set(stay_labels(inv))),   # type: ignore[attr-defined]
                            "own_hermes": bridgeconf.coexist_hermes_enabled(inv.config)}))
            return 0
        if len(code) != CODE_LENGTH:
            raise PlaceError("this code isn't whole: 16 letters and digits, as the app shows it", "code")
        host, port = parse_address(args.address or "")
        say("Checking the place…")
        meet(host, port, code)
        say(ui.done(f"Your place answers. To send: {', '.join(inv.names()) or 'no agent'}, with their memory, "  # type: ignore[attr-defined]
                    "conversations, skills, routines and files."))
        if left:
            say(ui.note(f"Agents in a space of their own stay here: {', '.join(left)} (a place has none yet)."))
        say(ui.note("They replace your place's agents. The place keeps the offer's model (your AI credit) for all of them."))
        staying = stays_here(inv)
        if staying:
            say(ui.note(staying))
        if not (args.yes or app) and not yes(ask("Send them? (y/n)", "y")):
            return 1
        stopped = deliver(inv, host, port, code, runner, home, args.keep, app.step if app else lambda state, **more: None)
    except (Exception, SystemExit) as exc:
        full = isinstance(exc, OSError) and exc.errno == errno.ENOSPC
        text = "not enough room left on this computer for the copy" if full \
            else exc.told() if isinstance(exc, moving.SqliteCopyError) and not app \
            else str(exc) if isinstance(exc, (PlaceError, SealedError, OSError)) else f"it stopped ({type(exc).__name__})"
        text = text[0].upper() + text[1:].rstrip(".") + "."
        say(ui.fail(text))
        if app:
            with contextlib.suppress(PlaceError):
                reason = "no_room" if full else exc.reason if isinstance(exc, PlaceError) else "failed"
                app.step("failed", error=text, reason=reason)
        return 0 if args.follow else 1
    if app:
        app.step("done")
    if stopped:
        say(ui.finale("Your agents are sent: the app shows them in your place."))
        say("They are stopped here. `bipagents resume` starts them again (they would then run in both places).")
    else:
        say(ui.finale("Sent! Your place is putting your agents in: the app shows how it goes (a few minutes)."))
        say(ui.note("They still run here too: their routines run twice and their bots answer from both places."))
    return 0


# -- the place: putting an export in ------------------------------------------------------------------------------------

def progress(base: Path, step: int, done: bool = False, error: Optional[str] = None,
             left_out: Optional[List[str]] = None) -> None:
    """What the app shows (the bridge reads it: GET /v1/import). `left_out`: what of the agents stayed out
    (profile_guard labels: `mcp:<name>`, `hooks`, `plugins`, `sandbox`…), said by the app once done."""
    label = error or (STEPS[step - 1] if 1 <= step <= len(STEPS) else "Ready")
    data = {"step": step, "total": len(STEPS), "label": label, "done": done, "error": error, "at": time.time(),
            **({"left_out": left_out} if left_out else {})}
    work = moving.place_work(base)
    with safe_archive.directory(base, work.relative_to(base).parts) as top:
        tmp = f".progress-{secrets.token_hex(8)}"
        fd = os.open(tmp, os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_WRONLY, 0o600, dir_fd=top)
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as out:
                json.dump(data, out)
            os.replace(tmp, "progress.json", src_dir_fd=top, dst_dir_fd=top)
        finally:
            with contextlib.suppress(FileNotFoundError):
                os.unlink(tmp, dir_fd=top)


def _remove(path: Path) -> None:
    if path.is_symlink() or path.is_file():
        path.unlink()
    elif path.is_dir():
        shutil.rmtree(path)


class Aside:
    """The place's agents moved out of the way (renamed, on the same disk), back as they were if the import fails."""

    def __init__(self, folder: Path):
        self.folder = folder
        self.moved: List[Tuple[Path, Path]] = []
        self.cleared: List[Tuple[Path, set]] = []
        _remove(folder)

    def take(self, path: Path) -> None:
        if not (path.exists() or path.is_symlink()):
            return
        dest = self.folder / f"{len(self.moved)}-{path.name}"
        dest.parent.mkdir(parents=True, exist_ok=True)
        path.rename(dest)
        self.moved.append((path, dest))

    def clear(self, folder: Path, keep: set) -> None:
        """Everything in `folder` but `keep` (and, if the import fails, whatever it put there removed first)."""
        for entry in sorted(folder.iterdir()) if folder.is_dir() else []:
            if entry.name not in keep:
                self.take(entry)
        self.cleared.append((folder, keep))

    def put_back(self) -> None:
        for folder, keep in self.cleared:
            for entry in sorted(folder.iterdir()) if folder.is_dir() else []:
                if entry.name not in keep:
                    _remove(entry)
        for path, dest in reversed(self.moved):
            _remove(path)
            dest.rename(path)
        self.moved, self.cleared = [], []

    def drop(self) -> None:
        _remove(self.folder)
        self.moved, self.cleared = [], []


def _move_children(source: Path, target: Path, skip: Tuple[str, ...] = ()) -> None:
    """Merge a private staged tree without descending through existing links in the destination."""
    def merge(src: int, dst: int, folder: Path, omit: Tuple[str, ...]) -> None:
        for name in sorted(os.listdir(src)):
            if name in omit:
                continue
            try:
                mode = os.stat(name, dir_fd=dst, follow_symlinks=False).st_mode
            except FileNotFoundError:
                mode = None
            if mode is not None and stat.S_ISDIR(mode):
                child = safe_archive.open_dir((name,), dst, make=False)
                try:
                    incoming = safe_archive.open_dir((name,), src, make=False)
                    try:
                        merge(incoming, child, folder / name, ())
                    finally:
                        os.close(incoming)
                finally:
                    os.close(child)
            elif mode is None or stat.S_ISREG(mode):
                os.replace(name, name, src_dir_fd=src, dst_dir_fd=dst)
            else:
                say(f"Refused import destination {str(folder / name)!r}")
                raise PlaceError(safe_archive.REFUSED)

    if not source.is_dir():
        return
    target.mkdir(mode=0o700, parents=True, exist_ok=True)
    with safe_archive.directory(source) as src, safe_archive.directory(target) as dst:
        merge(src, dst, target, skip)


# A table's header, as TOML allows it: `[a.b]`, `[[a]]`, spaces and a comment after it (`[agents.coach] # x`).
HEADER = re.compile(r"^\s*(\[\[?)\s*([^\[\]#]*?)\s*\]\]?\s*(#.*)?$")


def _sections(text: str) -> List[Tuple[str, List[str]]]:
    """A TOML file as (table, lines): what comes before any table under "", then each table with its lines. Only for
    the place's own config: an export's is read with tomllib and written again (merged_config), never by lines."""
    pieces: List[Tuple[str, List[str]]] = [("", [])]
    for line in text.splitlines():
        found = HEADER.match(line)
        if found:
            pieces.append((found.group(2).strip(), [line]))
        else:
            pieces[-1][1].append(line)
    return pieces


def _join(pieces: List[Tuple[str, List[str]]]) -> str:
    return "\n".join(line for _, lines in pieces for line in lines).rstrip("\n") + "\n"


def _person(table: str) -> bool:
    """The person's own tables of a bridge config (the rest describes the machine: the place's stay)."""
    return table.split(".", 1)[0] in ("agents", "pronunciations")


# What an agent of the export keeps of its bridge table: how it looks, sounds and answers, and its key. Never how the
# bridge reaches or runs it (`python`, `shares_apply` and the like are programs the bridge starts; `space`,
# `hermes_home`, `host_home` and the desktop's are paths and addresses of the computer): the place's own, as its
# agents have them (stack.py `bridge_toml`). bridge-rs/src/config.rs reads these keys.
AGENT_KEYS = ("display_name", "hermes_key", "voice", "server_voice", "category", "color", "outfit", "costumes",
              "answer_style", "answer_style_custom")


def _toml_string(text: str) -> str:
    """A TOML basic string: JSON's, with U+007F escaped too (TOML refuses it raw)."""
    return json.dumps(text, ensure_ascii=False).replace("\x7f", "\\u007f")


def _toml_key(key: str) -> str:
    return key if re.fullmatch(r"[A-Za-z0-9_-]+", key) else _toml_string(key)


def _toml_value(value: Any) -> Optional[str]:
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, str):
        return _toml_string(value)
    return None


def _agent_lines(table: str, values: Dict[str, Any], hermes_url: str, uploads: str) -> List[str]:
    lines = [f"[{table}]"]
    for key in AGENT_KEYS:
        shown = _toml_value(values.get(key))
        if shown is not None:
            lines.append(f"{key} = {shown}")
    lines += [f"hermes_url = {_toml_string(hermes_url)}", f"upload_dir_host = {_toml_string(uploads)}",
              f"upload_dir_container = {_toml_string(uploads)}"]
    return lines


def _pronunciation_pieces(data: Any) -> List[Tuple[str, List[str]]]:
    """An export's pronunciations written again: words and how to say them (strings), per language or not."""
    if not isinstance(data, dict):
        return []
    flat = [f"{_toml_key(k)} = {_toml_string(v)}" for k, v in data.items() if isinstance(k, str) and isinstance(v, str)]
    pieces = [("pronunciations", ["", "[pronunciations]"] + flat)] if flat else []
    for lang, words in data.items():
        if isinstance(lang, str) and isinstance(words, dict):
            lines = [f"{_toml_key(k)} = {_toml_string(v)}" for k, v in words.items()
                     if isinstance(k, str) and isinstance(v, str)]
            if lines:
                table = f"pronunciations.{_toml_key(lang)}"
                pieces.append((table, ["", f"[{table}]"] + lines))
    return pieces


def merged_config(place_text: str, imported_text: str, keep: List[str], main: Optional[str], root: Optional[str],
                  hub_local: str, root_uploads: Optional[Path], media: Dict[str, str],
                  profiles: Optional[Path] = None) -> str:
    """The place's bridge config with the export's agents (those in `keep`) and pronunciations instead of its own,
    and `media`'s roots added. The agent `main` (served at its hub's root) becomes the profile `root`. Each agent is
    served by the place's hub under /p/<profile>/ with its uploads in its profile (`profiles`), and keeps only
    AGENT_KEYS of its table; no agent keeps a tailnet address."""
    import tomllib
    pieces = [piece for piece in _sections(place_text) if not _person(piece[0])]
    hub = hub_local.rstrip("/")
    # the export's config read for real and written again: no line of it is copied (a header TOML allows but a
    # line splitter misses, `[agents.coach] # x`, would carry the programs the bridge starts)
    imported = tomllib.loads(imported_text) if imported_text else {}
    agents = imported.get("agents") if isinstance(imported.get("agents"), dict) else {}
    for name in keep:
        values = agents.get(name)
        if not isinstance(values, dict):
            continue
        if name == main and root:
            profile = root
        else:
            url = str(values.get("hermes_url") or "").rstrip("/")
            profile = url[len(hub) + 3:].split("/", 1)[0] if url.startswith(hub + "/p/") else name
            profile = profile if profile_ok(profile) else name
        if not profile_ok(profile):
            continue
        uploads = (root_uploads if name == main and root and root_uploads is not None
                   else (profiles / profile / "uploads" if profiles is not None else None))
        table = f"agents.{profile if name == main and root else _toml_key(name)}"
        pieces.append((table, [""] + _agent_lines(table, values, f"{hub}/p/{profile}",
                                                  str(uploads) if uploads is not None
                                                  else str(values.get("upload_dir_host") or ""))))
    pieces += _pronunciation_pieces(imported.get("pronunciations"))
    roots_at = next((i for i, (table, _) in enumerate(pieces) if table == "media.roots"), None)
    if roots_at is None and media:
        pieces.append(("media.roots", ["", "[media.roots]"]))
        roots_at = len(pieces) - 1
    if roots_at is not None:
        lines = pieces[roots_at][1]
        header = next(i for i, line in enumerate(lines)
                      if (found := HEADER.match(line)) and found.group(2).strip() == "media.roots")
        for prefix, folder in media.items():
            key = _toml_string(prefix)
            if not any(line.strip().startswith(f"{key} =") for line in lines):
                lines.insert(header + 1, f"{key} = {_toml_string(folder)}")
    return _join(pieces)


def _write_env(path: Path, values: Dict[str, Optional[str]]) -> None:
    """A Hermes .env with these keys set (None: removed), the others as they were."""
    lines = path.read_text(encoding="utf-8").splitlines() if path.exists() else []
    kept = [line for line in lines if line.split("=", 1)[0].strip().removeprefix("export ").strip() not in values]
    kept += [f"{key}={value}" for key, value in values.items() if value is not None]
    path.write_text("\n".join(kept) + "\n", encoding="utf-8")
    os.chmod(path, 0o600)


def place_profile(folder: Path, hub: Dict[str, Any], hub_env: Dict[str, str]) -> List[str]:
    """One profile brought in, set as the place's agents are: nothing of it that would run outside the sandbox
    (profile_guard.foreign: its programs, hooks, plugins, scripts and sandbox settings stay out), the hub's settings
    with its own ways over them, the offer's model (and nothing else answering for it), the place's sandbox, risky
    commands asked. Returns what stayed out."""
    import yaml
    from . import profile_guard
    left_out = profile_guard.foreign(folder)
    path = folder / "config.yaml"
    # the hub's settings, as the place's own agents are cloned from it (its sandbox, model, media rule
    # `gateway.strict`…), with the profile's own ways over them (profile_guard.KEPT)
    data = profile_guard.over_hub({k: v for k, v in hub.items() if k not in ("mcp_servers", "bot_peers")},
                                  read_yaml(path))
    for key in ("model", "terminal"):
        if not isinstance(hub.get(key), dict):
            data.pop(key, None)   # never the computer's (a terminal of its own would run on the server)
    data.setdefault("approvals", {})
    if isinstance(data["approvals"], dict):
        data["approvals"]["mode"] = "manual"
    for key in ("providers", "fallback_model", "fallback_providers", "smart_model_routing"):
        data.pop(key, None)
    for task in (data.get("auxiliary") or {}).values() if isinstance(data.get("auxiliary"), dict) else []:
        if isinstance(task, dict):
            task.update({"provider": "auto", "model": ""})
            for key in ("base_url", "api_key"):
                task.pop(key, None)
    if isinstance(data.get("delegation"), dict):
        for key in ("model", "provider", "base_url", "api_key", "fallback_providers"):
            data["delegation"].pop(key, None)
    extra = ((data.get("platforms") or {}).get("api_server") or {}).get("extra") if isinstance(data.get("platforms"), dict) else None
    if isinstance(extra, dict):
        extra.pop("model_routes", None)
    from . import routing
    routing.with_routing(data, routing.DEFAULT_ORDER)   # the providers EUrouter tries first (its cache)
    path.write_text(yaml.safe_dump(data, allow_unicode=True, sort_keys=False), encoding="utf-8")
    values: Dict[str, Optional[str]] = {key: hub_env[key] for key in MODEL_KEYS if hub_env.get(key)}
    if hub_env.get("HERMES_DOCKER_BINARY"):
        values["HERMES_DOCKER_BINARY"] = hub_env["HERMES_DOCKER_BINARY"]
    values.update({key: None for key in HUB_SERVER})   # served by the place's hub, under /p/<profile>/
    _write_env(folder / ".env", values)
    return left_out


def _free_name(profiles: Path, wanted: str) -> str:
    name, n = wanted, 2
    while (profiles / name).exists():
        name, n = f"{wanted}-{n}", n + 1
    return name


def profile_ok(name: str) -> bool:
    """A name Hermes takes for a profile (`hermes -p <name>`: its validate_profile_name)."""
    return bool(PROFILE_ID.fullmatch(name)) and name not in RESERVED_PROFILES


def root_name(profiles: Path, main: Optional[str]) -> str:
    """The profile the main profile becomes: the agent's own id when Hermes takes it, else ROOT_AGENT; free."""
    if main and profile_ok(main):
        name = _free_name(profiles, main)
        if profile_ok(name):
            return name
    return _free_name(profiles, ROOT_AGENT)


def under_new_id(data: Path, old: str, new: str) -> None:
    """What the computer's bridge kept under its main profile's agent id (« default », which no place can keep), under
    the id it has here: its conversation, routines, notices, groups and choices. (Not which vault items it had.)"""
    if (data / "bridge.db").is_file():
        with contextlib.closing(sqlite3.connect(data / "bridge.db")) as db, db:
            for (table,) in db.execute("SELECT name FROM sqlite_schema WHERE type = 'table'").fetchall():
                if any(column[1] == "agent" for column in db.execute(f'PRAGMA table_info("{table}")')):
                    db.execute(f'UPDATE OR IGNORE "{table}" SET agent = ? WHERE agent = ?', (new, old))

    def renamed(value: Any, key: str = "") -> Any:
        if isinstance(value, dict):   # (`default` is also the name of other things: a list's default model)
            return {new if k == old and (key == "agents" or not isinstance(v, str)) else k: renamed(v, k)
                    for k, v in value.items()}
        if isinstance(value, list):
            return [new if v == old else renamed(v) for v in value]
        return new if value == old and key == "agent" else value

    for path in [*data.glob("*.json"), data / "notebook" / "state.json"]:
        with contextlib.suppress(OSError, ValueError):
            before = json.loads(path.read_text(encoding="utf-8"))
            if (after := renamed(before)) != before:
                path.write_text(json.dumps(after, ensure_ascii=False), encoding="utf-8")


def _step(runner: hermes.Runner, args: List[str], cause: str, **kwargs: Any) -> str:
    """A command the import needs: its failure is the import's (never « done » with agents missing). `cause`: what
    the app shows under its own « L'import n'a pas abouti : tes agents sont restés comme avant. », in plain words."""
    try:
        return runner.run(args, **kwargs)
    except RuntimeError as exc:
        raise PlaceError(cause) from exc


def _check_destination(base: Path, work: Path, place: moving.Inventory) -> None:
    """No link stands for a live root of the place."""
    try:
        for root in (place.config.parent, place.hermes_home, place.data_dir):
            with safe_archive.checking(str(root)), safe_archive.directory(base, root.relative_to(base).parts, make=False):
                pass
    except (OSError, ValueError):
        raise PlaceError(safe_archive.REFUSED) from None


def bring_in(archive: Path, passphrase: str, runner: hermes.Runner, base: Optional[Path] = None,
             repo: Optional[Path] = None) -> Dict[str, Any]:
    """The whole import, as the bridge starts it. Returns the export's manifest."""
    import tomllib
    repo = repo or moving.REPO
    base = base or Path(os.environ.get("HOME") or Path.home())
    work = moving.place_work(base)
    config = base / ".config" / "bipagents" / "bridge.toml"
    place = moving.read_inventory(config, base)
    _check_destination(base, work, place)
    hub_home, profiles = place.hermes_home, place.hermes_home / "profiles"
    hub_local = str((place.toml.get("hermes") or {}).get("hub_url") or "")
    place_text = config.read_text(encoding="utf-8")
    hub_yaml, hub_env = read_yaml(hub_home / "config.yaml"), read_env(hub_home / ".env")
    from .update import gateway_units

    from .rustbridge import cli
    bridge = cli(base, repo)
    browsers = bool((place.toml.get("browser") or {}).get("enabled"))

    progress(base, 1)
    resealed = False
    tar, info, handle = moving.open_archive(archive, passphrase)
    scratch = work / "in"
    aside = None
    try:
        if not info.get("for_place"):
            raise PlaceError("this export wasn't made for a place (`bipagents send`)")
        lone = bool(info.get("lone"))
        _remove(scratch)
        target = moving.Target(home=base, repo=repo, tailnet_name=None, lan_address=None)
        summary = moving.restore(tar, info, target, untrusted=True)
        exported_keys = summary.get(moving.VAULT_KEYS)
        imported_config = scratch / "config" / "bridge.toml"
        source_hub = scratch / "hermes"
        if not source_hub.is_dir() or (lone and not (source_hub / "config.yaml").is_file()):
            raise PlaceError("this export has no Hermes settings")
        if imported_config.is_file() and imported_config.stat().st_size > safe_archive.MAX_JSON:
            raise PlaceError(safe_archive.TOO_LARGE)
        imported_before = imported_config.read_text(encoding="utf-8") if imported_config.is_file() else ""
        if not lone and not imported_before:
            raise PlaceError("the export holds no bridge config")
        imported = tomllib.loads(imported_before)
        source = info.get("source")
        if (not isinstance(source, dict) or not all(isinstance(source.get(k), str) for k in ("home", "repo"))
                or not isinstance(info.get("ports"), dict)):
            raise PlaceError(safe_archive.REFUSED)
        # Its paths and ports as this place's (each port once: the old and new blocks may overlap).
        new_ports = place.ports()
        mapping = {int(info["ports"][k]): int(new_ports[k]) for k in ("hub", "bridge", "desk")
                   if int(info["ports"].get(k) or 0) and int(info["ports"][k]) != int(new_ports[k])}
        marks = {old: f"BIPAGENTSPORT{i}X" for i, old in enumerate(mapping)}
        roots = [scratch / name for name in moving.PLACE_ROOTS]
        moving.rewrite(moving.settings_files(roots), moving.replacements(info, moving.Target(
            home=base, repo=repo, tailnet_name=None, lan_address=None, ports=marks)),
            [(re.compile(re.escape(mark)), str(mapping[old])) for old, mark in marks.items()])

        # Reject the entire archive before pausing services or replacing any live data.
        aside = Aside(work / "aside")
        progress(base, 2)
        for how, name in gateway_units():
            if how == "systemd":
                _step(runner, ["systemctl", "--user", "stop", name], "your agents couldn't be paused for the import")
        if browsers:   # the place's agents' browsers (services, containers) go with them
            _step(runner, bridge + ["browser", "remove", "--all", "--config", str(config)],
                  "your agents' browsers couldn't be closed", cwd=repo / "bridge")
            place_text = config.read_text(encoding="utf-8")

        # The place's agents out of the way; the export's in.
        aside.take(profiles)
        data_skip: Tuple[str, ...] = ()
        was_sealed = vault_keys.sealed(place.data_dir)
        if not lone:
            cert_dir = Path((place.toml.get("lan") or {}).get("cert_dir") or place.data_dir / "lan")
            own = PLACE_DATA | ({cert_dir.name} if cert_dir.parent == place.data_dir else set())
            space = vault_keys.space_dir(base)
            if space.parent == place.data_dir:
                # the space's folder is the place's (its key service): kept, but for a half that
                # opens none of the person's stores (put back if the import fails)
                own |= {space.name}
                aside.take(space / vault_keys.SPACE_FILES[0])
            aside.clear(place.data_dir, own)
            imported_lan = Path(((imported.get("lan") or {}).get("cert_dir")) or "lan").name
            data_skip = tuple(own | {imported_lan, "lan"})
        progress(base, 3)
        profiles.mkdir(mode=0o700, parents=True, exist_ok=True)
        _move_children(source_hub / "profiles", profiles)
        source_hermes = info["roots"].get("hermes", "")
        media: Dict[str, str] = {f"{source_hermes}/profiles": str(profiles)} if source_hermes else {}
        keep, main = brought(imported)
        root = root_name(profiles, main) if lone or main else None
        if root:
            # The main profile's own (its memory, conversations, skills, routines) becomes a profile of its own,
            # served by the place's hub under /p/<root>/ with its key.
            _move_children(source_hub, profiles / root, skip=tuple(moving.HERMES_SKIP_ROOT | {"profiles"}))
            if main and root != main:
                under_new_id(scratch / "data", main, root)
        elif (source_hub / "media").is_dir():
            _move_children(source_hub / "media", hub_home / "media")
        # Keep older media aliases only when they refer to a tree actually brought here.
        if source_hermes:
            media_home = (profiles / root if root else hub_home) / "media"
            media[f"{source_hermes}/media"] = str(media_home)
            aliases = (imported.get("media") or {}).get("roots") or {}
            for old, new in aliases.items():
                rel = moving._relative(Path(str(new)), Path(source_hermes))
                if rel and rel[0] in ("media", "profiles") and ".." not in rel:
                    dest = profiles if rel[0] == "profiles" else media_home
                    media.setdefault(str(old), str(dest.joinpath(*rel[1:])))
        # Beside a Hermes of one's own, an agent's work files are the bridge's, not its profile's (as here).
        for name in keep:
            url = str(imported["agents"][name].get("hermes_url") or "").rstrip("/")
            profile = root if root and name == main else url.rsplit("/", 1)[-1]
            if profile_ok(profile):
                _move_children(scratch / "data" / "workspaces" / name.encode().hex(), profiles / profile / "workspace")
        reseal = False
        if not lone:
            _move_children(scratch / "data", place.data_dir, skip=data_skip)
            if exported_keys is not None:
                vault_keys.back_to_today(place.data_dir, exported_keys)
            reseal = vault_keys.files_came(place.data_dir, place.data_dir, was_sealed, base)
        left_out: Dict[str, List[str]] = {}
        for folder in sorted(profiles.iterdir()):
            if folder.is_dir() and (folder / "config.yaml").is_file():
                out = place_profile(folder, hub_yaml, hub_env)
                if out:
                    left_out[folder.name] = out
            elif folder.is_dir():   # a folder Hermes would serve without a config of its own: its code out too
                from . import profile_guard
                out = profile_guard.strip_code(folder)
                if out:
                    left_out[folder.name] = out
            # The bridge regenerates the ports and relay settings. Never follow a profile's old browser link.
            with contextlib.suppress(FileNotFoundError):
                path = (place.browsers_root / folder.name).relative_to(base)
                with safe_archive.directory(base, path.parts, make=False) as browser:
                    for name in ("ports.json", "mcp.json"):
                        with contextlib.suppress(FileNotFoundError):
                            os.unlink(name, dir_fd=browser)
        imported_text = scratch_config_text(scratch)
        # the export's agents in place of the place's (any may go), under the bridge's lock (bridgeconf)
        bridgeconf.update(config, lambda now: merged_config(now, imported_text, keep, main, root, hub_local,
                                                            (profiles / root / "uploads") if root else None, media,
                                                            profiles),
                          removing=bridgeconf.ANY)
        for name, out in left_out.items():   # the journal's (the app's: progress.json `left_out`)
            print(f"Not brought in {name}: {', '.join(out)}", flush=True)
        info["left_out_code"] = sorted({label for out in left_out.values() for label in out}
                                       | set(summary.get("left_out_code", ())))

        progress(base, 4)
        from . import migrations
        for line in migrations.run(runner, base):
            runner.log.append(line)
        if reseal:   # the person's stores over a sealed place: sealed again, once, with the place's own key service
            resealed = True
            vault_keys.enable(None, say=runner.log.append, base=base)
        for how, name in gateway_units():
            if how == "systemd":
                _step(runner, ["systemctl", "--user", "start", name], "your agents couldn't be started again")
        # Every profile served to the app as the place's agents are (its key, uploads in the sandbox, the bridge's
        # tools, Bot Mode; those of a Hermes alone claimed), then their browsers from the place's own ports. Each
        # checked: an agent not claimed is a failed import (the lab, 19/11: « done » with no agent at all).
        _step(runner, bridge + ["adopt", "--config", str(config)], "an agent you sent couldn't be set up here", cwd=repo / "bridge")
        # They are in and served: said now (the bridge waits for the end of this run to tell: place_import.rs), and
        # nothing below undoes it. A server stopped from here on: the place has them, the computer never starts its own.
        progress(base, len(STEPS), done=True, left_out=info["left_out_code"] or None)
        if browsers:   # a browser not starting is said, the import kept (the bridge's `browser add --all` at the next
            # update, or the app's switch, brings it)
            try:
                runner.run(bridge + ["browser", "add", "--all", "--config", str(config)], cwd=repo / "bridge")
            except Exception as exc:   # noqa: BLE001
                say(f"Imported, but an agent's browser didn't start: {str(exc)[-300:]}")
    except BaseException:
        if aside is None:
            raise
        aside.put_back()
        bridgeconf.write(config, place_text, removing=bridgeconf.ANY)
        if resealed:
            # its bridge holds the new sealing's place key in memory: started again, it takes the old one back
            from .family import bridge_restart
            runner.run(bridge_restart(base), check=False)
        for how, name in gateway_units():
            if how == "systemd":
                runner.run(["systemctl", "--user", "start", name], check=False)
        if browsers:
            runner.run(bridge + ["browser", "add", "--all", "--config", str(config)], cwd=repo / "bridge", check=False)
        raise
    finally:
        tar.close()
        handle.close()
        with contextlib.suppress(OSError):   # (the next import removes them)
            _remove(scratch)
    with contextlib.suppress(OSError):
        aside.drop()
    return info


def scratch_config_text(scratch: Path) -> str:
    path = scratch / "config" / "bridge.toml"
    return path.read_text(encoding="utf-8") if path.is_file() else ""


@contextlib.contextmanager
def alone(base: Path, wait: float = 900) -> Iterator[None]:
    """This run's lock, held to its end (the bridge sees by it that an import goes on, or stopped half-way), and the
    updates': one going on ends first, none starts and restarts the bridge while the data changes."""
    import fcntl
    from . import migrations
    deadline = time.monotonic() + wait
    with open(moving.place_work(base) / "import.lock", "w") as lock, contextlib.ExitStack() as held:
        fcntl.flock(lock, fcntl.LOCK_EX)
        while True:
            try:
                held.enter_context(migrations.update_lock(base))
                break
            except migrations.NotYet:
                if time.monotonic() >= deadline:
                    raise PlaceError("your place is being updated: try again later") from None
                time.sleep(3)
        yield


def import_place_main(argv: List[str]) -> int:
    parser = argparse.ArgumentParser(prog="bipinstall import-place", description="Put an export sent from a computer "
                                     "(`bipagents send`) into this place, in place of its agents; the bridge runs it")
    parser.add_argument("--archive", required=True, help="the export the bridge received")
    parser.add_argument("--passphrase-file", required=True, help="a file holding its code (deleted once read)")
    args = parser.parse_args(argv)
    base = Path(os.environ.get("HOME") or Path.home())
    secret = Path(args.passphrase_file)
    passphrase = secret.read_text(encoding="utf-8").strip()
    secret.unlink(missing_ok=True)
    archive = Path(args.archive)
    runner = hermes.Runner()
    try:
        with alone(base):
            bring_in(archive, passphrase, runner, base)
            settle_in(archive, runner, base)
    except Exception as exc:   # whatever it is, said: the person's agents wait stopped on their computer
        message = str(exc) if isinstance(exc, (PlaceError, SealedError)) else "the export couldn't be put in"
        with contextlib.suppress(SealedError, OSError):
            progress(base, 0, error=message)
        cause = f" ({exc.__cause__})" if exc.__cause__ else ""
        print(f"Import failed: {exc}{cause}", flush=True)   # the journal's; the app shows `message`
        archive.unlink(missing_ok=True)
        from .family import bridge_restart
        runner.run(bridge_restart(base), check=False)
        return 1
    print("Imported.", flush=True)
    return 0


def settle_in(archive: Path, runner: hermes.Runner, base: Path) -> None:
    """After the agents are in (said already): nothing here fails the import."""
    archive.unlink(missing_ok=True)
    from . import conversations
    from .family import bridge_restart
    runner.run(bridge_restart(base), check=False)   # it comes back with its agents
    try:   # their conversations as a place keeps them, now rather than at its next update
        conversations.activate_if_managed(runner, base, base / ".config" / "bipagents" / "bridge.toml")
    except Exception as exc:   # noqa: BLE001
        print(f"The conversations stay as the computer had them until the next update: {exc}", flush=True)
