import base64
import hashlib
import json
import secrets
import sys
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "installer"))

TEMPLATE = ROOT / "installer" / "cloud" / "user-data.yaml"


def render(pair: str, language: str = "fr", profile: str = "solo") -> str:
    """What the apps do: three placeholders, nothing else."""
    return (TEMPLATE.read_text(encoding="utf-8").replace("{{pair}}", pair).replace("{{language}}", language)
            .replace("{{profile}}", profile))


def test_the_user_data_the_apps_send_sets_up_the_server_and_runs_the_cloud_install(tmp_path):
    from bipinstall import cloud

    pair = base64.urlsafe_b64encode(secrets.token_bytes(32)).decode().rstrip("=")
    text = render(pair)
    assert text.startswith("#cloud-config\n") and "{{" not in text
    data = yaml.safe_load(text)
    assert data["users"][1] == {"name": "bip", "shell": "/bin/bash", "lock_passwd": True}   # no sudo
    assert {"podman", "catatonit", "uidmap", "ufw", "unattended-upgrades"} <= set(data["packages"])
    assert {"rsync", "openssh-client", "openssl", "procps"} <= set(data["packages"])   # a move's (11/12: no rsync)
    files = {f["path"]: f for f in data["write_files"]}
    setup = files["/etc/bipagents/cloud.json"]
    assert setup["permissions"] == "0600"
    (tmp_path / "cloud.json").write_text(setup["content"])
    assert cloud.read(tmp_path / "cloud.json") == cloud.CloudSetup(pair=pair, language="fr", profile="solo")
    assert "ip_unprivileged_port_start = 443" in files["/etc/sysctl.d/60-bipagents.conf"]["content"]
    assert "PasswordAuthentication no" in files["/etc/ssh/sshd_config.d/10-bipagents.conf"]["content"]
    commands = data["runcmd"]
    # Nothing in but SSH (by key) and the bridge's door; the install as `bip`, then the secret's copy removed.
    assert commands.index("ufw default deny incoming") < commands.index("ufw --force enable")
    assert "ufw allow 443/tcp" in commands and not any("ufw allow 80" in c for c in commands)
    install = next(c for c in commands if "/install.sh |" in c)
    assert install.startswith("sudo -iu bip ") and "--cloud /etc/bipagents/cloud.json" in install
    # Hermes and the agents' images first, ready-made, once for the server (root's own BipAgents), both at once.
    shared = next(c for c in commands if "bipinstall.shared_hermes enable" in c)
    assert "bipinstall.shared_images pull --timer" in shared and shared.count(" & ") == 2 and "wait;" in shared
    clone = next(c for c in commands if "git clone" in c)
    assert "/usr/local/lib/bipagents/repo" in clone   # where the seat agent keeps root's checkout (SHARED_REPO)
    assert commands.index(clone) < commands.index(shared) < commands.index(install)
    # Root's checkout at the default branch's latest (origin/HEAD: stable, or main on the first repository, which
    # has no stable), in words a guichet replaces when its update wave pins a commit (guichet-rs/src/bootstrap.rs,
    # SHARED_AT): the shared Hermes of the version the places install, once, right after the clone. Its install
    # line keeps the guichet's other marker (INSTALL).
    at = "checkout --quiet --force origin/HEAD"
    checkout = next(c for c in commands if at in c)
    assert checkout.startswith("git -C /usr/local/lib/bipagents/repo ")
    assert render("x" * 43).count(at) == 1
    assert commands.index(checkout) == commands.index(clone) + 1 and commands.index(checkout) < commands.index(shared)
    assert install.count("| bash -s -- --cloud") == 1
    assert {"zstd", "python3-yaml"} <= set(data["packages"])
    assert install.endswith("|| exit 1")  # keep the setup for a retry if the installer failed
    assert commands.index(install) < next(i for i, c in enumerate(commands) if c.startswith("shred"))
    assert commands.index("loginctl enable-linger bip") < commands.index(install)
    # Compressed memory ahead of the swap file, its module installed when the kernel keeps it apart (never failing
    # the boot); logs kept small.
    zram = next(c for c in commands if "zram" in c)
    assert zram.startswith('modprobe zram || apt-get install -y "linux-modules-extra-$(uname -r)"; modprobe zram && ')
    assert zram.endswith("|| true")
    # Debian's zram-generator starts the device as it is installed (lz4): set up again with the settings written
    assert zram.index("zram-generator.conf") < zram.index("systemctl restart systemd-zram-setup@zram0.service") < zram.index(
        "systemctl start dev-zram0.swap")
    assert commands.index(zram) < next(i for i, c in enumerate(commands) if "/swapfile" in c) < commands.index(install)
    assert "SystemMaxUse=200M" in files["/etc/systemd/journald.conf.d/60-bipagents.conf"]["content"]
    assert "MaxRetentionSec=30day" in files["/etc/systemd/journald.conf.d/60-bipagents.conf"]["content"]


def test_no_model_key_or_other_secret_has_a_place_in_it():
    text = TEMPLATE.read_text(encoding="utf-8")
    import re
    assert text.isascii(), "DigitalOcean ignores a user-data holding non-ASCII characters (accents, guillemets)"
    assert sorted(set(re.findall(r"\{\{(\w+)\}\}", text))) == ["language", "pair", "profile"]
    assert "KEY" not in text.replace("SSH", "")
    # far under the providers' user-data limits (32 KiB at Hetzner, the guichet's USER_DATA_MAX; 64 KB at DigitalOcean),
    # with room for what the guichet adds (the places' setups)
    assert len(render("x" * 43).encode()) < 20_000


def test_the_server_reboots_at_night_when_an_update_asks_at_a_minute_of_its_own(tmp_path):
    """unattended-upgrades reboots by itself when an update needs it (a kernel's fixes only count after one), whoever
    is connected, between 00:00 and 00:44 server time: the minute comes from the machine id, so it is the same each
    time and the servers of a region don't go down together. Updates run at 23:00-23:30, just before."""
    import subprocess
    data = yaml.safe_load(render("x" * 43))
    files = {f["path"]: f["content"] for f in data["write_files"]}
    reboot = files["/etc/apt/apt.conf.d/52bipagents-reboot"]
    assert 'Automatic-Reboot "true";' in reboot and 'Automatic-Reboot-WithUsers "true";' in reboot
    assert 'Automatic-Reboot-Time "00:20";' in reboot   # until the minute of its own is written
    timer = files["/etc/systemd/system/apt-daily-upgrade.timer.d/60-bipagents.conf"]
    assert "OnCalendar=\nOnCalendar=*-*-* 23:00\n" in timer and "RandomizedDelaySec=30min" in timer
    assert "$nrconf{restart} = 'a';" in files["/etc/needrestart/conf.d/60-bipagents.conf"]
    # never cloud-init's own units: restarted by runcmd's apt-get on Debian 13, they killed the first boot halfway
    assert "$nrconf{override_rc}{qr(^cloud-)} = 0;" in files["/etc/needrestart/conf.d/60-bipagents.conf"]
    commands = data["runcmd"]
    minute = next(c for c in commands if "53bipagents-reboot-time" in c)
    assert commands.index(minute) < commands.index("systemctl daemon-reload") < commands.index(
        "loginctl enable-linger bip")
    found = set()
    for machine_id in ("0000aaaa", "ffffffff", "4f3a1b2c", "a1b2c3d4"):
        (tmp_path / "machine-id").write_text(machine_id + "0" * 24 + "\n")
        out = tmp_path / "time"
        command = minute.replace("/etc/machine-id", str(tmp_path / "machine-id")).replace(
            "/etc/apt/apt.conf.d/53bipagents-reboot-time", str(out))
        assert subprocess.run(["sh", "-c", command]).returncode == 0
        text = out.read_text()
        assert text == 'Unattended-Upgrade::Automatic-Reboot-Time "00:%02d";\n' % (int(machine_id[:4], 16) % 45)
        found.add(text)
    assert len(found) > 1


def test_servers_installed_before_get_the_same_night_reboot_with_one_command():
    """nightly-reboot.sh (root, once, on a server installed before 2026-10-22): user-data's settings word for word,
    the same minute, and on a guichet's server the seat agent taken again with its reboot notice."""
    import subprocess
    path = ROOT / "installer" / "cloud" / "nightly-reboot.sh"
    text = path.read_text(encoding="utf-8")
    assert text.isascii() and subprocess.run(["bash", "-n", str(path)]).returncode == 0
    data = yaml.safe_load(render("x" * 43))
    files = {f["path"]: f["content"] for f in data["write_files"]}
    for name in ("/etc/apt/apt.conf.d/52bipagents-reboot",
                 "/etc/systemd/system/apt-daily-upgrade.timer.d/60-bipagents.conf",
                 "/etc/needrestart/conf.d/60-bipagents.conf"):
        assert f"cat > {name} <<'EOF'\n{files[name]}EOF\n" in text
    minute = next(c for c in data["runcmd"] if "53bipagents-reboot-time" in c)
    assert "\n" + minute + "\n" in text
    assert "ExecStop=/usr/bin/python3 $lib/seat-agent.py --rebooting" in text
    assert "systemctl enable --now bipagents-reboot-notice.service" in text


def test_the_seat_agent_tells_the_guichet_of_a_reboot_only(monkeypatch):
    """At shutdown (bipagents-reboot-notice.service): a reboot under way is told to the guichet, a stop is not, and
    a guichet that doesn't answer never holds the shutdown up beyond the call's timeout."""
    agent = _seat_agent()
    calls = []
    monkeypatch.setattr(agent, "call", lambda conf, method, path, body=None: calls.append((method, path)) or {})
    jobs = {"text": "1215 reboot.target start waiting\n1216 systemd-reboot.service start waiting\n"}

    class Done:
        def __init__(self, stdout):
            self.stdout = stdout

    monkeypatch.setattr(agent.subprocess, "run", lambda *a, **k: Done(jobs["text"]))
    assert agent.rebooting({"url": "https://g", "token": "t"}) == 0 and calls == [("POST", "/v1/server/rebooting")]
    jobs["text"] = "1215 poweroff.target start waiting\n"
    assert agent.rebooting({}) == 0 and len(calls) == 1

    def unreachable(*a, **k):
        raise OSError("no network")

    jobs["text"] = "1 reboot.target start waiting\n"
    monkeypatch.setattr(agent, "call", unreachable)
    assert agent.rebooting({}) == 0


def test_the_seat_script_is_ascii_and_refuses_a_wrong_call(tmp_path):
    """add-seat.sh runs as root at first boot (the guichet's script) and for the seat agent: ASCII like user-data,
    and nothing done when called without a place number of 1 or more and an existing setup file."""
    import subprocess
    path = ROOT / "installer" / "cloud" / "add-seat.sh"
    text = path.read_text(encoding="utf-8")
    assert text.isascii() and "--cloud $setup" in text and 'ufw allow "$port/tcp"' in text
    assert '[ "$n" -eq 1 ] && user="bip"' in text
    for args in ([], ["0", str(path)], ["x", str(path)], ["2", str(tmp_path / "missing.json")]):
        assert subprocess.run(["bash", str(path), *args], capture_output=True).returncode == 2
    # A version the guichet pins is a commit's 40 characters, nothing else (checked before anything is done).
    assert 'BIPAGENTS_TO=$version' in text and "${pin}bash -s -- --cloud $setup" in text
    for version in ("main", "x" * 40, "0123abc", "a" * 40 + "; rm -rf /"):
        setup = tmp_path / "setup.json"
        setup.write_text(json.dumps({"v": 1, "port": 444, "version": version}))
        assert subprocess.run(["bash", str(path), "2", str(setup)], capture_output=True).returncode == 2


def _seat_agent():
    import importlib.util
    spec = importlib.util.spec_from_file_location("seat_agent", ROOT / "installer" / "cloud" / "seat-agent.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _signed(key, body):
    return {"id": body["order"], "body": json.dumps(body, sort_keys=True, separators=(",", ":")),
            "signature": base64.b64encode(key.sign(json.dumps(body, sort_keys=True, separators=(",", ":")).encode()))
            .decode()}


def test_the_seat_agent_does_only_signed_orders_for_its_server(tmp_path):
    """installer/cloud/seat-agent.py (root, every two minutes): an order is done only when the guichet's key signed
    it, for this server, not expired, for a place whose door matches, and not done before."""
    import shutil
    import subprocess
    import time
    import pytest
    from cryptography.hazmat.primitives import serialization
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

    agent = _seat_agent()
    assert (ROOT / "installer" / "cloud" / "seat-agent.py").read_text(encoding="utf-8").isascii()
    key, other = Ed25519PrivateKey.generate(), Ed25519PrivateKey.generate()
    pub = tmp_path / "guichet.pub"
    pub.write_bytes(key.public_key().public_bytes(serialization.Encoding.PEM,
                                                  serialization.PublicFormat.SubjectPublicKeyInfo))
    now = time.time()
    body = {"order": 7, "server": "vps-1", "seat": 2, "action": "reset", "expires": int(now + 3600),
            "setup": {"v": 1, "pair": "p" * 43, "language": "fr", "profile": "solo", "port": 444}}
    order = _signed(key, body)
    assert agent.accepted(order, "vps-1", set(), now) == body
    assert agent.accepted(order, "vps-1", {7}, now) is None                 # done before
    assert agent.accepted(order, "vps-2", set(), now) is None               # another server's
    assert agent.accepted(order, "vps-1", set(), now + 7200) is None        # expired
    for change in ({"action": "run"}, {"seat": 0}, {"seat": 3}):
        assert agent.accepted(_signed(key, {**body, **change}), "vps-1", set(), now) is None
    assert agent.accepted({**order, "id": 8}, "vps-1", set(), now) is None   # signed for another order
    # A big server's places, up to the 40th (door 482): no further.
    last = {**body, "seat": 40, "setup": {**body["setup"], "port": 482}}
    assert agent.accepted(_signed(key, last), "vps-1", set(), now) == last
    assert agent.accepted(_signed(key, {**last, "seat": 41, "setup": {**body["setup"], "port": 483}}), "vps-1", set(),
                          now) is None
    # A version to bring the place to: a full commit, nothing else.
    update = {"order": 9, "server": "vps-1", "seat": 3, "action": "update", "expires": int(now + 3600),
              "commit": "0123456789abcdef0123456789abcdef01234567"}
    assert agent.accepted(_signed(key, update), "vps-1", set(), now) == update
    for change in ({"commit": "0123456"}, {"commit": "main"}, {"commit": "0123456789abcdef0123456789abcdef0123456; rm"},
                   {"commit": None}):
        assert agent.accepted(_signed(key, {**update, **change}), "vps-1", set(), now) is None
    # ... from the public repository it names (2026-11-15: the switch to the organisation's, and back): a known one only
    old, new = "https://github.com/Alexbob0/BipAgents.git", "https://github.com/BipAgents/BipAgents.git"  # known-public-repos
    stranger = "https://github.com/someone/BipAgents.git"  # known-public-repos (not one)
    for repo in (new, old):
        assert agent.accepted(_signed(key, {**update, "repo": repo}), "vps-1", set(), now) == {**update, "repo": repo}
    for repo in (stranger, new[:-4], "", 7, new + "; rm -rf /"):
        assert agent.accepted(_signed(key, {**update, "repo": repo}), "vps-1", set(), now) is None
    # A place pairing again: a pairing secret, nothing else.
    again = {"order": 10, "server": "vps-1", "seat": 1, "action": "reopen", "expires": int(now + 3600), "pair": "q" * 43}
    assert agent.accepted(_signed(key, again), "vps-1", set(), now) == again
    for change in ({"pair": "short"}, {"pair": "q" * 42 + "/"}, {"pair": None}, {"pair": "a\nb" * 20}):
        assert agent.accepted(_signed(key, {**again, **change}), "vps-1", set(), now) is None
    assert agent.account(1) == "bip" and agent.account(3) == "bip3"
    probe = subprocess.run(["openssl", "pkeyutl", "-help"], capture_output=True, text=True)
    if shutil.which("openssl") is None or "-rawin" not in probe.stdout + probe.stderr:
        pytest.skip("no OpenSSL 3 here")
    assert agent.verified(order["body"], order["signature"], str(pub))
    assert not agent.verified(order["body"].replace("vps-1", "vps-2"), order["signature"], str(pub))
    assert not agent.verified(order["body"], _signed(other, body)["signature"], str(pub))
    assert not agent.verified(order["body"], "not base64!", str(pub))


def test_the_seat_agent_reads_the_last_use_only_when_it_is_a_number(tmp_path):
    agent = _seat_agent()
    assert agent.used(str(tmp_path)) is None
    state = tmp_path / ".local" / "state" / "bipagents"
    state.mkdir(parents=True)
    (state / "used").write_text("1762950000")
    assert agent.used(str(tmp_path)) == 1762950000
    (state / "used").write_text("")
    assert agent.used(str(tmp_path)) is None


def test_the_seat_agent_s_heartbeat_says_only_states_a_version_a_time_and_numbers(tmp_path, monkeypatch):
    """Each place: its door answers on the server, its Hermes runs, the BipAgents commit it runs, the time of its last
    backup that worked; the server: memory, swap, disk, load. Nothing else."""
    import os
    import pwd
    import socket
    agent = _seat_agent()
    home = tmp_path / "bip"
    (home / ".local" / "state" / "bipagents").mkdir(parents=True)
    (home / ".local" / "state" / "bipagents" / "backup.json").write_text('{"last_ok": 1790000000.5, "note": "x"}')
    (home / "BipAgents" / ".git").mkdir(parents=True)
    (home / "BipAgents" / ".git" / "HEAD").write_text("ref: refs/heads/main\n")
    (home / "BipAgents" / ".git" / "packed-refs").write_text("# pack-refs\n0123456789abcdef0123 refs/heads/main\n")
    users = {"bip": (home, 1000), "bip2": (tmp_path / "bip2", 1001)}

    def getpwnam(name):
        if name not in users:
            raise KeyError(name)
        return pwd.struct_passwd((name, "x", users[name][1], users[name][1], "", str(users[name][0]), "/bin/bash"))

    monkeypatch.setattr(agent.pwd, "getpwnam", getpwnam)
    listening = socket.socket()
    listening.bind(("127.0.0.1", 0))
    listening.listen()
    port = listening.getsockname()[1]
    monkeypatch.setattr(agent, "door_open", lambda p: p == 443)
    monkeypatch.setattr(agent, "running", lambda uid, words: uid == 1000 and words == ("hermes", "gateway"))
    (tmp_path / "bip2" / ".local" / "state" / "bipagents").mkdir(parents=True)
    (tmp_path / "bip2" / ".local" / "state" / "bipagents" / "asleep").write_text("1790000000")
    # its last person action (bridge-rs/src/used.rs): in the beat; place 1's bridge never wrote one, nothing said
    (tmp_path / "bip2" / ".local" / "state" / "bipagents" / "used").write_text("1789990000\n")
    # place 2's encrypted disk waits for its key (place-disk.py): locked, not down
    disk = agent._place_disk()
    for name in ("KEYS", "LOCKED"):
        monkeypatch.setattr(disk, name, str(tmp_path / name))
        (tmp_path / name).mkdir()
    monkeypatch.setattr(disk, "swept", lambda: True)
    monkeypatch.setattr(agent, "_place_disk", lambda: disk)
    (tmp_path / "KEYS" / "bip2.json").write_text('{"token": "its-own"}')
    (tmp_path / "LOCKED" / "bip2.json").write_text('{"since": 1790000000, "reason": "key service unreachable", "tries": 3}')
    assert agent.health() == {"1": {"up": True, "hermes": True, "asleep": False, "version": "0123456789ab",
                                    "backup": 1790000000.5, "locked": None, "space_encryption": "plain",
                                    "disk_key_service": None},
                              "2": {"up": False, "hermes": False, "asleep": True, "version": None, "backup": None,
                                    "locked": "key service unreachable", "used": 1789990000,
                                    "space_encryption": "encrypted",
                                    "disk_key_service": hashlib.sha256(b"its-own").hexdigest()}}
    (home / agent.BACKUP_STATE).write_text('{"sqlite_raw":true,"last_error":"private directory"}')
    assert agent.health()["1"]["backup_warning"] == "sqlite_locked"
    assert "private directory" not in str(agent.health())
    (home / agent.BACKUP_STATE).write_text('{"restic_blocked":true,"last_error":"private details"}')
    assert agent.health()["1"]["backup_warning"] == "restic_blocked"
    assert "private details" not in str(agent.health())
    for unread in ("2", "0"):
        (home / agent.BACKUP_STATE).write_text('{"unread":' + unread + '}')
        assert agent.health()["1"]["backup_unread"] == int(unread)
    (home / agent.BACKUP_STATE).write_text('{"thin_failing_since":8,"thin_failed_at":8,"unread":"private"}')
    assert "backup_unread" not in agent.health()["1"]
    assert agent.health()["1"]["thin_failing_since"] == 8
    thin = home / agent.BACKUP_THIN
    thin.write_text('{"thin_preemptions":2}')
    assert "backup_cleanup_failed" not in agent.health()["1"]
    assert "thin_failing_since" not in agent.health()["1"]
    thin.write_text('{"thin_failing_since":10,"thin_failed_at":10,"pruned":1}')
    assert agent.health()["1"]["thin_failing_since"] == 10
    assert "backup_cleanup_failed" not in agent.health()["1"]
    thin.write_text('{"thin_failing_since":10,"thin_failed_at":20,"thin_error":"private details"}')
    assert agent.health()["1"]["backup_cleanup_failed"] is True
    assert agent.health()["1"]["thin_failing_since"] == 10
    assert "private details" not in str(agent.health())
    for invalid in ("true", "0", "-1", "1e999", '"bad"'):
        thin.write_text('{"thin_failing_since":' + invalid + '}')
        assert "thin_failing_since" not in agent.health()["1"]
    thin.write_text('{"pruned":30}')
    assert agent.health()["1"]["backup_cleanup_failed"] is False
    assert "thin_failing_since" not in agent.health()["1"]
    monkeypatch.undo()
    assert agent.door_open(port) is True
    listening.close()
    assert agent.door_open(port) is False
    # What runs is found by its command line, for the account only.
    proc = tmp_path / "proc"
    (proc / "123").mkdir(parents=True)
    (proc / "123" / "cmdline").write_bytes(b"/home/bip/.hermes/venv/bin/python\0-m\0hermes\0gateway\0run\0")
    (proc / "self").mkdir()
    assert agent.running(os.getuid(), ("hermes", "gateway"), proc=str(proc))
    assert not agent.running(os.getuid(), ("bipbridge",), proc=str(proc))
    assert not agent.running(os.getuid() + 1, ("hermes",), proc=str(proc))
    meminfo = tmp_path / "meminfo"
    meminfo.write_text("MemTotal:        8000000 kB\nMemAvailable:    3000000 kB\nSwapTotal:       2097148 kB\n"
                       "SwapFree:        1048576 kB\nHugePages_Total:       0\n")
    (tmp_path / "uptime").write_text("754.31 2900.02\n")
    numbers = agent.vitals(str(meminfo), str(tmp_path), str(tmp_path / "uptime"))
    assert set(numbers) == {"memory_mb", "available_mb", "swap_mb", "swap_used_mb", "disk_gb", "disk_free_gb", "load",
                            "uptime", "space_hardened", "vault_agent", "protected_moves", "reboot_held"}
    assert numbers["protected_moves"] is True
    assert numbers["uptime"] == 754 and agent.uptime(str(tmp_path / "missing")) is None
    assert numbers["memory_mb"] == 7812 and numbers["available_mb"] == 2929 and numbers["swap_used_mb"] == 1023


def _places(agent, monkeypatch, uids):
    import pwd

    def getpwnam(name):
        if name not in uids:
            raise KeyError(name)
        return pwd.struct_passwd((name, "x", uids[name], uids[name], "", "/home/" + name, "/bin/bash"))

    monkeypatch.setattr(agent.pwd, "getpwnam", getpwnam)


def test_each_place_gets_a_soft_share_of_the_server_s_memory_and_cpu(tmp_path, monkeypatch):
    """Each running place's user slice: MemoryHigh = 80 % of the memory shared among the places (never under a
    place's floor) or the guichet's share, its hard part (MemoryMax, MemorySwapMax: test_place_hard_cap.py) above
    it, CPUWeight equal, TasksMax generous; set again only when one differs."""
    agent = _seat_agent()
    _places(agent, monkeypatch, {"bip": 1000, "bip2": 1001, "bip3": 1002})
    root = tmp_path / "user.slice"
    (root / "user-1000.slice").mkdir(parents=True)
    (root / "user-1000.slice" / "memory.high").write_text("max\n")
    (root / "user-1001.slice").mkdir()
    for name, value in (("memory.high", 2133 * 1024 * 1024), ("memory.max", 2261 * 1024 * 1024), ("cpu.weight", 100),
                        ("pids.max", 8192)):
        (root / "user-1001.slice" / name).write_text("%d\n" % value)
    # bip3: no slice (its services not started): nothing set for it. A server without swap here.
    swaps = str(tmp_path / "no-swaps")
    calls = []
    agent.ceiling(8000, {}, str(root), lambda *args: calls.append(args), swaps=swaps)
    assert calls == [("systemctl", "set-property", "user-1000.slice", "MemoryHigh=2133M", "MemoryMax=2261M",
                      "MemorySwapMax=64M", "CPUWeight=100", "TasksMax=8192")]
    calls.clear()
    # the guichet's share, as far as the place's hard part less its step over MemoryHigh (review 10/12: never
    # MemoryHigh == MemoryMax)
    agent.ceiling(8000, {"memory_high_share": 0.5}, str(root), lambda *args: calls.append(args), swaps=swaps)
    assert [c[3] for c in calls] == ["MemoryHigh=2197M", "MemoryHigh=2197M"]
    assert agent.limits(8000, 1, {"memory_high_share": 0.5})["MemoryHigh"] == 4000
    # the shares: two places on a 4 GB server (zram and the 2 GB swap file), one alone, many on a small one (the
    # floor, MemoryMax never above the memory less the system's part)
    swap = (1950, 2047)
    assert agent.limits(3900, 2, {}, swap) == {"MemoryHigh": 1560, "MemoryMax": 1688, "MemorySwapMax": 1261,
                                               "CPUWeight": 100, "TasksMax": 8192}
    assert agent.limits(3900, 1, {}, swap)["MemoryMax"] <= 3900 - agent.SYSTEM_MB
    assert agent.limits(3900, 8, {}, swap)["MemoryHigh"] == agent.PLACE_FLOOR_MB
    assert agent.limits(3900, 0, {}, swap) == agent.limits(3900, 1, {}, swap)
    assert agent.ceiling_mb(8000, {"memory_high_share": 5}) == agent.ceiling_mb(8000, {"memory_high_share": True}) \
        == 6400
    # The guichet's answer: a known setting within reason is kept, anything else is not.
    settings = tmp_path / "settings.json"
    agent.keep_settings({"orders": []}, str(settings))
    agent.keep_settings({"settings": {"memory_high_share": 0.02}}, str(settings))
    agent.keep_settings({"settings": {"memory_max": 1, "place_disk_gib": 500}}, str(settings))
    assert not settings.exists()
    agent.keep_settings({"settings": {"memory_high_share": 0.4}}, str(settings))
    assert json.loads(settings.read_text()) == {"memory_high_share": 0.4}
    agent.keep_settings({"settings": {"place_disk_gib": 8}}, str(settings))
    assert json.loads(settings.read_text()) == {"memory_high_share": 0.4, "place_disk_gib": 8}


def test_the_beat_says_each_place_s_memory_now_and_its_peak_since_the_last_beat(tmp_path, monkeypatch):
    """The contract with the guichet: {"places": {"<seat>": {"mem_mb": n, "mem_peak_mb": n}}}, in MB."""
    import shutil
    agent = _seat_agent()
    _places(agent, monkeypatch, {"bip": 1000, "bip2": 1001})
    root = tmp_path / "user.slice"
    samples = str(tmp_path / "run" / "memory.json")
    mb = 1024 * 1024
    for uid in (1000, 1001):
        (root / ("user-%d.slice" % uid)).mkdir(parents=True)

    def at(uid, current, peak=None):
        (root / ("user-%d.slice" % uid) / "memory.current").write_text("%d\n" % (current * mb))
        if peak is not None:
            (root / ("user-%d.slice" % uid) / "memory.peak").write_text("%d\n" % (peak * mb))

    at(1000, 900, 1200)
    at(1001, 300)                 # a kernel without memory.peak: the samples only
    agent.sample(str(root), samples)
    at(1000, 2500, 2600)
    at(1001, 700)
    agent.sample(str(root), samples)
    at(1000, 1100, 2600)
    at(1001, 400)
    # the first beat: the lifetime peak is not known to be recent, the samples are
    assert agent.places_memory(str(root), samples) == {"1": {"mem_mb": 1100, "mem_peak_mb": 2500},
                                                       "2": {"mem_mb": 400, "mem_peak_mb": 700}}
    # the next: a high between two samples shows in memory.peak (risen since the last beat)
    at(1000, 1000, 3100)
    assert agent.places_memory(str(root), samples) == {"1": {"mem_mb": 1000, "mem_peak_mb": 3100},
                                                       "2": {"mem_mb": 400, "mem_peak_mb": 400}}
    # and then nothing higher: the peak is now
    assert agent.places_memory(str(root), samples)["1"] == {"mem_mb": 1000, "mem_peak_mb": 1000}
    # a place whose services do not run holds nothing
    shutil.rmtree(root / "user-1001.slice")
    assert agent.places_memory(str(root), samples)["2"] == {"mem_mb": 0, "mem_peak_mb": 0}
    # the sampler's units, written once
    units, ran = tmp_path / "units", []
    units.mkdir()
    agent.sampler("/usr/local/lib/bipagents", str(units), lambda *args: ran.append(args))
    agent.sampler("/usr/local/lib/bipagents", str(units), lambda *args: ran.append(args))
    assert ran == [("systemctl", "daemon-reload"), ("systemctl", "enable", "--now", "bipagents-memory.timer")]
    assert "ExecStart=/usr/bin/python3 /usr/local/lib/bipagents/seat-agent.py --sample" in \
        (units / "bipagents-memory.service").read_text()
    assert "OnUnitActiveSec=15s" in (units / "bipagents-memory.timer").read_text()


def test_journal_retention_matches_first_boot_and_restarts_only_journald_once(tmp_path):
    agent = _seat_agent()
    files = {f["path"]: f["content"] for f in yaml.safe_load(render("x" * 43))["write_files"]}
    expected = files[agent.JOURNAL_CONF]
    calls = []

    def restart(command, *, check, timeout):
        assert check and timeout > 0
        calls.append(command)

    for name, old in (("absent", None), ("old", "[Journal]\nSystemMaxUse=200M\n"), ("new", expected)):
        path = tmp_path / name / "60-bipagents.conf"
        if old is not None:
            path.parent.mkdir()
            path.write_text(old)
        calls.clear()
        agent.journal_retention(str(path), restart)
        assert path.read_text() == expected
        before = path.stat()
        agent.journal_retention(str(path), restart)
        assert path.stat().st_ino == before.st_ino and path.stat().st_mtime_ns == before.st_mtime_ns
        assert calls == ([] if old == expected else [["systemctl", "restart", "systemd-journald"]])


def test_journal_retention_retries_a_failed_restart(tmp_path):
    import subprocess
    import pytest
    agent = _seat_agent()
    path = str(tmp_path / "60-bipagents.conf")
    calls = []

    def restart(command, **kwargs):
        calls.append(command)
        if len(calls) == 1:
            raise subprocess.CalledProcessError(1, command)

    with pytest.raises(subprocess.CalledProcessError):
        agent.journal_retention(path, restart)
    agent.journal_retention(path, restart)
    agent.journal_retention(path, restart)
    assert len(calls) == 2


def test_the_beat_s_body_and_its_order(tmp_path, monkeypatch):
    agent = _seat_agent()
    conf = tmp_path / "guichet.json"
    conf.write_text('{"url": "https://g", "token": "t", "server": "vps-1"}')
    monkeypatch.setattr(agent, "CONF", str(conf))
    monkeypatch.setattr(agent, "SETTINGS", str(tmp_path / "settings.json"))
    steps, sent = [], []
    monkeypatch.setattr(agent, "health", lambda: {"1": {"up": True}})
    monkeypatch.setattr(agent, "vitals", lambda: {"memory_mb": 7812})
    monkeypatch.setattr(agent, "places_memory", lambda: {"1": {"mem_mb": 812, "mem_peak_mb": 1630}})
    monkeypatch.setattr(agent, "places_activity", lambda memory: memory)
    monkeypatch.setattr(agent, "memory_settled", lambda server: steps.append(("settled", server["memory_mb"])))
    monkeypatch.setattr(agent, "disk_settled", lambda: {"1": {"disk_mb": 900, "disk": "ok"}})
    monkeypatch.setattr(agent, "zram", lambda: steps.append("zram"))

    def deny():   # every round, before the beat; whatever it raises never stops the round (review M2)
        steps.append("deny_places_ssh")
        raise UnicodeDecodeError("utf-8", b"\xff", 0, 1, "invalid start byte")
    monkeypatch.setattr(agent, "deny_places_ssh", deny)

    def journal():
        steps.append("journal")
        raise OSError("read-only")
    monkeypatch.setattr(agent, "journal_retention", journal)

    def call(conf, method, path, body=None):
        sent.append((path, body))
        return {"orders": [], "settings": {"memory_high_share": 0.3}}

    monkeypatch.setattr(agent, "call", call)
    assert agent.main([]) == 0
    assert sent == [("/v1/server/beat", {"seats": {"1": {"up": True}}, "server": {"memory_mb": 7812},
                                         "places": {"1": {"mem_mb": 812, "mem_peak_mb": 1630, "disk_mb": 900,
                                                          "disk": "ok"}}})]
    assert steps == ["deny_places_ssh", "journal", ("settled", 7812), ("settled", 7812), "zram"]
    assert json.loads((tmp_path / "settings.json").read_text()) == {"memory_high_share": 0.3}


def test_a_long_order_keeps_the_server_beating(tmp_path, monkeypatch):
    # 2026-11-07: a place's update waits up to 5 minutes for its turns, several in a row; the timer starts no other
    # run meanwhile and the guichet takes 10 minutes of silence for down. The run beats again from a thread.
    import time
    agent = _seat_agent()
    conf = tmp_path / "guichet.json"
    conf.write_text('{"url": "https://g", "token": "t", "server": "vps-1"}')
    for name, value in (("CONF", conf), ("SETTINGS", tmp_path / "settings.json"), ("DONE", tmp_path / "done")):
        monkeypatch.setattr(agent, name, str(value))
    monkeypatch.setattr(agent, "BEAT_EVERY", 0.1)
    monkeypatch.setattr(agent, "health", lambda: {"1": {"up": True}, "2": {"up": True}})
    monkeypatch.setattr(agent, "vitals", lambda: {"memory_mb": 7812})
    monkeypatch.setattr(agent, "places_memory", lambda: {"1": {"mem_mb": 812}})
    monkeypatch.setattr(agent, "places_activity", lambda memory: memory)
    monkeypatch.setattr(agent, "memory_settled", lambda server: None)
    monkeypatch.setattr(agent, "disk_settled", lambda: {"1": {"disk_mb": 900}})
    monkeypatch.setattr(agent, "zram", lambda: None)
    monkeypatch.setattr(agent, "deny_places_ssh", lambda: True)
    monkeypatch.setattr(agent, "journal_retention", lambda: None)
    monkeypatch.setattr(agent, "add_moves", lambda beat: beat.__setitem__("moves", {"m1": {"phase": "copy"}}))
    monkeypatch.setattr(agent, "verified", lambda body, signature: True)
    monkeypatch.setattr(agent, "accepted", lambda order, server, done, now: json.loads(order["body"]))
    updated = []
    monkeypatch.setattr(agent, "update_order", lambda seat, commit: updated.append(seat) or time.sleep(0.35) or True)
    orders = [{"id": n, "body": json.dumps({"action": "update", "seat": n, "commit": "a" * 40}), "signature": "s"}
              for n in (1, 2)]
    sent = []

    def call(conf, method, path, body=None):
        sent.append((path, body))
        return {"orders": orders if len(sent) == 1 else [{"id": 99}], "settings": {}}

    monkeypatch.setattr(agent, "call", call)
    assert agent.main([]) == 0
    assert updated == [1, 2]   # the later beats' orders are left: the first beat's are done
    paths = [path for path, _ in sent]
    assert paths[0] == "/v1/server/beat" and sent[0][1]["moves"] == {"m1": {"phase": "copy"}}
    first_done, second_done = paths.index("/v1/server/orders/1/done"), paths.index("/v1/server/orders/2/done")
    # during each place's update, and between them: beats again, without the moves (the run's own thread's)
    assert paths[1:first_done].count("/v1/server/beat") >= 2
    assert paths[first_done + 1:second_done].count("/v1/server/beat") >= 2
    again = [body for path, body in sent[1:] if path == "/v1/server/beat"]
    assert all(body == {"seats": {"1": {"up": True}, "2": {"up": True}}, "server": {"memory_mb": 7812},
                        "places": {"1": {"mem_mb": 812, "disk_mb": 900}}} for body in again)
    count = len(sent)
    time.sleep(0.3)
    assert len(sent) == count   # the run over: no more beats
    # a beat that fails never stops the orders
    agent.log = lambda text: logged.append(text)
    logged = []
    with agent.Beating({}, {}, every=0.05, send=lambda: 1 / 0):
        time.sleep(0.2)
    assert logged and all(line.startswith("beat between orders not sent") for line in logged)


def test_the_beat_carries_the_beta_measures_times_and_counts_only(tmp_path):
    agent = _seat_agent()
    home = tmp_path / "bip"
    data = home / ".local" / "share" / "hermes-bridge"
    data.mkdir(parents=True)
    (data / "measures.json").write_text(json.dumps({
        "guide_message_at": 1793000000.5, "first_accept_at": True, "routine_at": -3,
        "message_hours": [1793001600, 1792998000, "x", 1793001600], "team_proposed": 2, "team_ticked": 3.0,
        "team_refused": "1", "text": "never sent"}))
    assert agent.activity(str(home), now=1793000000)["measures"] == {
        "guide_message_at": 1793000000.5, "team_proposed": 2, "team_ticked": 3,
        "message_hours": [1792998000, 1793001600]}
    (data / "measures.json").write_text("[1]")
    assert "measures" not in agent.activity(str(home), now=1793000000)


def test_weekly_usage_sends_only_ten_booleans_once_even_when_idle(tmp_path, monkeypatch):
    from types import SimpleNamespace
    agent = _seat_agent()
    monday = 4 * 86400 + 2900 * agent.WEEK
    empty = dict.fromkeys(("notebook", "sharing", "proposal_shown", "proposal_accepted", "routine",
                           "browser", "vault_payment", "voice", "file", "agent_page"), False)
    monkeypatch.setattr(agent, "WEEKLY_SENT", str(tmp_path / "sent.json"))
    monkeypatch.setattr(agent.pwd, "getpwnam", lambda _: SimpleNamespace(pw_dir=str(tmp_path)))
    received, weeks = [], []
    def call(conf, method, path, body):
        weeks.append(body.get("usage_week"))
        received.append(body["places"]["1"].get("measures", {}).get("weekly"))
        return {"weekly_received": len(received) != 4}
    monkeypatch.setattr(agent, "call", call)
    path = tmp_path / agent.MEASURES
    path.parent.mkdir(parents=True)
    def send(at, data, enabled=True):
        path.write_text(json.dumps({"team_proposed": 0, **data}))
        place = agent.activity(str(tmp_path), now=at) if enabled else {}
        agent.send_beat({}, {"places": {"1": place}}, now=at + 300)

    idle = {"weekly": {"monday": monday, "current": empty, "previous": None}}
    send(monday, idle)  # no week before installation
    send(monday + agent.WEEK, {})  # old bridge
    send(monday + agent.WEEK, idle, enabled=False)
    send(monday + agent.WEEK, idle)  # no acknowledgement
    send(monday + agent.WEEK, idle)
    send(monday + agent.WEEK, idle)
    assert received == [None, None, None, empty, empty, None]
    assert weeks == [None, None, None, "2025-08-04", "2025-08-04", None]
    # Even if the local receipt was lost, there is no catch-up once the guichet closes the week.
    (tmp_path / "sent.json").unlink()
    send(monday + agent.WEEK + 86400, idle)
    assert received[-1] is None and weeks[-1] is None
    next_week = monday + 2 * agent.WEEK
    private = dict(empty, file=True, text="private", site="private", amount=12)
    data = {"weekly": {"monday": next_week, "current": empty, "previous": private}}
    send(next_week, data)
    assert weeks[-1] == "2025-08-11"
    assert received[-1] == dict(empty, file=True)
    assert all(type(v) is bool for v in received[-1].values())
    assert agent.weekly_flags(data, next_week + 2 * agent.WEEK) == empty
    for bad in (1, "private", None, [], {}):
        private["file"] = bad
        assert agent.weekly_flags(data, next_week) is None


def test_only_fresh_anonymous_egress_results_from_the_running_bridge(tmp_path):
    import json
    import os
    agent = _seat_agent()
    path = tmp_path / agent.EGRESS_SEEN
    path.parent.mkdir(parents=True)
    view = {"ok": False, "relay": True, "browser": False, "last": "browser"}
    path.write_text(json.dumps(dict(view, pid=42, url="private")))

    def seen(**kw):
        return agent.egress_seen(str(tmp_path), os.getuid(), alive=lambda pid, uid: pid == 42, **kw)

    assert seen() == view
    assert seen(now=path.stat().st_mtime + 181) is None
    for extra in ({"pid": 41}, {"last": "private"}, {"browser": 1}, {"ok": "yes"}):
        path.write_text(json.dumps({**view, "pid": 42, **extra}))
        assert seen() is None
    path.unlink()
    path.symlink_to(tmp_path / "other")
    path.write_text(json.dumps(dict(view, pid=42)))
    assert seen() is None


def test_the_beat_says_what_each_place_s_bridge_files_say_of_it(tmp_path, monkeypatch):
    """busy, tz, last_active_at, next_routine_at: read from the bridge's and Hermes' files, left out when unknown."""
    import os
    agent = _seat_agent()
    home = tmp_path / "bip"
    assert agent.activity(str(home), now=1793000000) == {"busy": False, "own_spaces": 0}
    state = home / ".local" / "state" / "bipagents"
    state.mkdir(parents=True)
    (state / "busy").write_text("1793000000")
    os.utime(state / "busy", (1792999950, 1792999950))
    data = home / ".local" / "share" / "hermes-bridge"
    data.mkdir(parents=True)
    (data / "time.json").write_text('{"time_zone": "Europe/Paris", "device": "Asia/Tokyo"}')
    (data / "sleep.json").write_text('{"last": 1792990000.5, "asleep": false}')
    for agent_name, jobs in (("vie", [{"next_run_at": "2026-10-27T07:00:00+01:00", "enabled": True},
                                      {"next_run_at": "2026-10-27T05:00:00+01:00", "state": "paused"}]),
                             ("lea", {"jobs": [{"next_run_at": "2026-10-27T06:30:00+00:00"},
                                               {"next_run_at": "nonsense"}]})):
        folder = home / ".hermes" / "profiles" / agent_name / "cron"
        folder.mkdir(parents=True)
        (folder / "jobs.json").write_text(json.dumps(jobs))
    assert agent.activity(str(home), now=1793000000) == {
        "busy": True, "tz": "Europe/Paris", "last_active_at": "2026-10-26T04:46:40Z",
        "next_routine_at": "2026-10-27T06:00:00Z", "own_spaces": 0}
    # a marker the bridge stopped refreshing (it stopped): not busy; a zone that is not one: left out
    (data / "time.json").write_text('{"time_zone": "", "device": "$(reboot)"}')
    assert agent.activity(str(home), now=1793000000 + 600) == {
        "busy": False, "last_active_at": "2026-10-26T04:46:40Z", "next_routine_at": "2026-10-27T06:00:00Z",
        "own_spaces": 0}
    # its agents in their own space (a folder with its profiles each; anything else isn't one)
    for name in ("vie", "ghibli"):
        (data / "spaces" / name / "profiles").mkdir(parents=True)
    (data / "spaces" / "half-made").mkdir()
    assert agent.activity(str(home), now=1793000000 + 600)["own_spaces"] == 2
    _places(agent, monkeypatch, {"bip": 1000})
    monkeypatch.setattr(agent.pwd, "getpwnam", lambda name: type("P", (), {"pw_dir": str(home)})()
                        if name == "bip" else (_ for _ in ()).throw(KeyError(name)))
    places = agent.places_activity({"1": {"mem_mb": 800, "mem_peak_mb": 900}, "2": {"mem_mb": 0, "mem_peak_mb": 0}})
    assert places["1"]["mem_mb"] == 800 and "next_routine_at" in places["1"]
    assert places["2"] == {"mem_mb": 0, "mem_peak_mb": 0}


def test_zram_is_set_up_on_a_server_without_it_with_user_data_s_own_settings(tmp_path):
    import os
    agent = _seat_agent()
    data = yaml.safe_load(render("x" * 43))
    line = next(c for c in data["runcmd"] if "zram-generator.conf" in c)
    assert "printf '%s'" % agent.ZRAM_CONF.replace("\n", "\\n") in line
    swaps = tmp_path / "swaps"
    swaps.write_text("Filename\tType\tSize\tUsed\tPriority\n/swapfile file 2097148 0 -2\n")
    tried, conf, ran = tmp_path / "lib" / "zram-tried", tmp_path / "zram-generator.conf", []

    def runner(*args):
        ran.append(args)
        if args[0] == "systemctl" and args[-1] == "dev-zram0.swap":
            swaps.write_text(swaps.read_text() + "/dev/zram0 partition 4000000 0 100\n")
        return 0

    assert agent.zram(str(swaps), str(tried), str(conf), runner) is True
    assert conf.read_text() == agent.ZRAM_CONF
    assert ran[:2] == [("modprobe", "zram"), ("apt-get", "install", "-y", "systemd-zram-generator")]
    # the module kept apart (Ubuntu's cloud kernels): linux-modules-extra for the kernel running, then loaded
    swaps.write_text("Filename\tType\tSize\tUsed\tPriority\n")
    tried.unlink()
    ran.clear()
    loads = []

    def without_module(*args):
        ran.append(args)
        if args[0] == "modprobe":
            loads.append(1)
            return 1 if len(loads) == 1 else 0
        return runner(*args) if args[-1] == "dev-zram0.swap" else 0

    assert agent.zram(str(swaps), str(tried), str(conf), without_module) is True
    assert ran[:4] == [("modprobe", "zram"), ("apt-get", "install", "-y", "linux-modules-extra-" + os.uname().release),
                       ("modprobe", "zram"), ("apt-get", "install", "-y", "systemd-zram-generator")]
    ran.clear()
    assert agent.zram(str(swaps), str(tried), str(conf), runner) is True and ran == []   # on: nothing more
    # not possible (apt busy): tried again an hour later, not every two minutes
    swaps.write_text("Filename\tType\tSize\tUsed\tPriority\n")
    tried.unlink()
    assert agent.zram(str(swaps), str(tried), str(conf), lambda *a: ran.append(a) or 1) is False
    assert agent.zram(str(swaps), str(tried), str(conf), lambda *a: ran.append(a) or 1) is False
    assert ran == [("modprobe", "zram"), ("apt-get", "install", "-y", "linux-modules-extra-" + os.uname().release)]


def test_each_place_s_ai_credit_state_is_written_where_its_bridge_reads_it(tmp_path):
    """The beat's answer says each place's AI credit state (the guichet's credit_pool.rs); the place's bridge pauses its
    routines, browser and background tasks while it is "full" or "stopped" (bridge-rs/src/credit.rs)."""
    import os
    agent = _seat_agent()
    uid, gid = os.getuid(), os.getgid()
    one, two, three = tmp_path / "bip", tmp_path / "bip2", tmp_path / "bip3"
    for home in (one, two, three):
        home.mkdir()
    homes = {1: (str(one), uid, gid), 2: (str(two), uid, gid), 3: (str(three), uid, gid)}
    agent.keep_credit({"orders": []}, homes)   # an older guichet: nothing written
    assert not (one / agent.CREDIT).exists()
    agent.keep_credit({"credit": {"1": {"state": "full", "resumes": 1793491200},
                                  "2": {"state": "ok", "resumes": 1793491200},
                                  "3": {"state": "$(reboot)"}}}, homes)
    assert json.loads((one / agent.CREDIT).read_text()) == {"state": "full", "resumes": 1793491200.0}
    assert json.loads((two / agent.CREDIT).read_text())["state"] == "ok"
    assert not (three / agent.CREDIT).exists()
    assert oct((one / agent.CREDIT).stat().st_mode & 0o777) == "0o644"
    # a link the place put there is replaced, never followed
    target = tmp_path / "elsewhere"
    target.write_text("keep")
    os.unlink(two / agent.CREDIT)
    os.symlink(target, two / agent.CREDIT)
    agent.keep_credit({"credit": {"2": {"state": "stopped"}}}, homes)
    assert target.read_text() == "keep"
    assert json.loads((two / agent.CREDIT).read_text()) == {"state": "stopped"}
    # a place left out (its subscription over): its file removed, ok
    assert not (one / agent.CREDIT).exists()
    # the guichet's week (02/12): its period too, the bridge words the pause a week's; anything else left out
    agent.keep_credit({"credit": {"1": {"state": "full", "resumes": 1796612400, "period": "week"},
                                  "2": {"state": "full", "resumes": 1796612400, "period": "$(reboot)"}}}, homes)
    assert json.loads((one / agent.CREDIT).read_text()) == {"state": "full", "resumes": 1796612400.0, "period": "week"}
    assert json.loads((two / agent.CREDIT).read_text()) == {"state": "full", "resumes": 1796612400.0}
    assert agent.CREDIT == ".local/state/bipagents/credit.json"


def test_a_new_place_gets_the_shared_hermes_and_images_of_its_version_first(tmp_path, monkeypatch):
    """add-seat.sh runs `seat-agent.py --prepare <version>` before a place's install: root's checkout at that version
    (main when none is pinned), its ready-made Hermes, its images pulled into the server's store (the nightly pull
    set up once), so the place's install points at them instead of fetching its own."""
    import io
    import os
    agent = _seat_agent()
    ran = []

    class Done:
        returncode = 0

    exists = os.path.exists
    monkeypatch.setattr(agent.subprocess, "run", lambda args, **kw: ran.append(list(args)) or Done())
    monkeypatch.setattr(agent, "shared_on", lambda: True)
    monkeypatch.setattr(agent, "SHARED_REPO", str(tmp_path / "repo"))
    monkeypatch.setattr(agent, "log", lambda text: None)
    monkeypatch.setattr(agent, "open", lambda *a, **k: io.StringIO(), raising=False)   # its logs in /var/log
    monkeypatch.setattr(agent.os.path, "exists", lambda p: False if str(p).endswith("image-views.service") else exists(p))
    assert agent.main(["--prepare", "main"]) == 0
    assert ran[0][:4] == ["git", "clone", "--quiet", "--filter=blob:none"]
    assert ran[0][-2] == "https://github.com/BipAgents/BipAgents.git"
    assert ran[2][-1] == "origin/stable"                     # the latest: stable where the repository has it
    assert ran[3][-1] == "origin/stable"
    assert ran[4] == ["python3", "-m", "bipinstall.shared_hermes", "build"]
    assert ran[5] == ["python3", "-m", "bipinstall.shared_images", "pull", "--timer"]
    ran.clear()
    agent.prepare_shared("a" * 40)
    assert ran[2][-1] == "a" * 40
    # a repository without stable (the first one): main
    ran.clear()

    class Missing:
        returncode = 1

    monkeypatch.setattr(agent.subprocess, "run", lambda args, **kw: ran.append(list(args)) or (
        Missing() if "rev-parse" in args else Done()))
    agent.prepare_shared("main")
    assert ran[3][-1] == "origin/main"
    # the commit lives in the organisation's repository (an update order, add-seat.sh's setup): root's checkout there
    (tmp_path / "repo" / ".git").mkdir(parents=True)
    ran.clear()
    new = "https://github.com/BipAgents/BipAgents.git"  # known-public-repos
    assert agent.main(["--prepare", "b" * 40, new]) == 0
    assert ran[0] == ["git", "-C", str(tmp_path / "repo"), "remote", "set-url", "origin", new]
    assert ran[2][-1] == "b" * 40
    ran.clear()
    other = "https://github.com/someone/BipAgents.git"  # known-public-repos (not one)
    assert agent.main(["--prepare", "b" * 40, other]) == 0
    assert not any("set-url" in args for args in ran), "an unknown repository is never taken"
    text = (ROOT / "installer" / "cloud" / "add-seat.sh").read_text(encoding="utf-8")
    prepare = text.index('seat-agent.py" --prepare "${version:-main}" $repo')
    assert 'pin="${pin}BIPAGENTS_TO_REPO=$repo "' in text   # the version's repository, a known one (case above it)
    # install.sh of the pinned version itself, never the branch's tip (review R10)
    assert 'installer="https://raw.githubusercontent.com/${slug%.git}/$version/install.sh"' in text
    assert 'bash -c "curl -fsSL $installer | ${pin}bash -s -- --cloud $setup"' in text
    assert text.index("--ceiling") < prepare < text.index("curl -fsSL $installer |")


def test_an_update_order_naming_a_repository_moves_the_place_there(tmp_path, monkeypatch):
    """2026-11-15: an update order may name the public repository its commit lives in (the switch to the BipAgents
    organisation's, and its way back): root's checkout and the place's install go there (install.sh moves its origin
    for BIPAGENTS_TO_REPO); an order naming none leaves both where they are."""
    import io
    import types
    agent = _seat_agent()
    prepared, ran = [], []
    monkeypatch.setattr(agent.pwd, "getpwnam", lambda user: types.SimpleNamespace(pw_uid=1002, pw_dir=str(tmp_path)))
    monkeypatch.setattr(agent, "prepare_shared", lambda commit, repo=None: prepared.append((commit, repo)))
    for name in ("refresh_tools", "shared_gc", "log"):
        monkeypatch.setattr(agent, name, lambda *a, **k: None)
    monkeypatch.setattr(agent, "own_disk", lambda user, settings: None)
    monkeypatch.setattr(agent, "read_json", lambda path: {})
    monkeypatch.setattr(agent, "open", lambda *a, **k: io.StringIO(), raising=False)
    monkeypatch.setattr(agent.subprocess, "run", lambda args, **kw: ran.append(list(args)))
    new, commit = "https://github.com/BipAgents/BipAgents.git", "c" * 40  # known-public-repos
    assert agent.update_order(2, commit, moves=str(tmp_path / "moves"), home=str(tmp_path), repo=new)
    assert prepared == [(commit, new)]
    assert ran[-1][:2] == ["sudo", "-iu"] and "BIPAGENTS_TO=" + commit in ran[-1]
    assert "BIPAGENTS_TO_REPO=" + new in ran[-1]
    assert ran[-1].index("BIPAGENTS_TO_REPO=" + new) < ran[-1].index("BipAgents/install.sh")
    prepared.clear(), ran.clear()
    assert agent.update_order(2, commit, moves=str(tmp_path / "moves"), home=str(tmp_path))
    assert prepared == [(commit, None)] and not any(a.startswith("BIPAGENTS_TO_REPO") for a in ran[-1])


def test_a_pretest_order_updates_that_place_alone_and_leaves_what_the_server_shares(tmp_path, monkeypatch):
    """Review R11 (15/11): a pre-test place's order (`"pretest": true`, before Alex's OK) must not move what the
    server's production places share: root's checkout (the images' nightly pull runs from it), the seat tools, the
    images' store (`localhost/bipagents-browser:latest`). Its shared Hermes is made from a checkout of its own."""
    import io
    import types
    agent = _seat_agent()
    ran, calls = [], []

    class Done:
        returncode = 0

    monkeypatch.setattr(agent.pwd, "getpwnam", lambda user: types.SimpleNamespace(pw_uid=1002, pw_dir=str(tmp_path)))
    monkeypatch.setattr(agent, "SHARED_REPO", str(tmp_path / "repo"))
    monkeypatch.setattr(agent, "PRETEST_REPO", str(tmp_path / "repo-pretest"))
    monkeypatch.setattr(agent, "shared_on", lambda: True)
    monkeypatch.setattr(agent, "refresh_tools", lambda *a, **k: calls.append("refresh_tools"))
    monkeypatch.setattr(agent, "prepare_shared", lambda *a, **k: calls.append("prepare_shared"))
    for name in ("shared_gc", "log"):
        monkeypatch.setattr(agent, name, lambda *a, **k: None)
    monkeypatch.setattr(agent, "own_disk", lambda user, settings: None)
    monkeypatch.setattr(agent, "read_json", lambda path: {})
    monkeypatch.setattr(agent, "open", lambda *a, **k: io.StringIO(), raising=False)
    monkeypatch.setattr(agent.subprocess, "run", lambda args, **kw: ran.append(list(args)) or Done())
    (tmp_path / "repo" / ".git").mkdir(parents=True)
    commit = "d" * 40
    assert agent.update_order(2, commit, moves=str(tmp_path / "moves"), home=str(tmp_path), pretest=True)
    assert calls == [], f"what the server shares was touched: {calls}"
    touched = [a for a in ran if str(tmp_path / "repo") in a and str(tmp_path / "repo-pretest") not in " ".join(a)]
    assert touched == [], f"root's checkout moved: {touched}"
    assert not any("shared_images" in " ".join(a) for a in ran), "the images' store pulled"
    assert any(a[-1] == commit and str(tmp_path / "repo-pretest") in a for a in ran), "its own checkout at its commit"
    assert any(a[:4] == ["python3", "-m", "bipinstall.shared_hermes", "build"] for a in ran)
    assert ran[-1][:2] == ["sudo", "-iu"] and "BIPAGENTS_TO=" + commit in ran[-1]
    # the order's word, checked: a boolean or nothing
    now = __import__("time").time()
    body = {"order": 3, "server": "vps-1", "seat": 2, "action": "update", "expires": int(now + 3600),
            "commit": commit, "pretest": True}
    assert agent.accepted({"id": 3, "body": json.dumps(body)}, "vps-1", set(), now) == body
    assert agent.accepted({"id": 3, "body": json.dumps({**body, "pretest": "yes"})}, "vps-1", set(), now) is None
    # a production order: the whole server's preparation, as before
    calls.clear()
    assert agent.update_order(2, commit, moves=str(tmp_path / "moves"), home=str(tmp_path))
    assert calls == ["prepare_shared", "refresh_tools"]


def test_an_update_order_naming_a_repository_moves_the_place_there(tmp_path, monkeypatch):
    """2026-11-15: an update order may name the public repository its commit lives in (the switch to the BipAgents
    organisation's, and its way back): root's checkout and the place's install go there (install.sh moves its origin
    for BIPAGENTS_TO_REPO); an order naming none leaves both where they are."""
    import io
    import types
    agent = _seat_agent()
    prepared, ran = [], []
    monkeypatch.setattr(agent.pwd, "getpwnam", lambda user: types.SimpleNamespace(pw_uid=1002, pw_dir=str(tmp_path)))
    monkeypatch.setattr(agent, "prepare_shared", lambda commit, repo=None: prepared.append((commit, repo)))
    for name in ("refresh_tools", "shared_gc", "log"):
        monkeypatch.setattr(agent, name, lambda *a, **k: None)
    monkeypatch.setattr(agent, "own_disk", lambda user, settings: None)
    monkeypatch.setattr(agent, "read_json", lambda path: {})
    monkeypatch.setattr(agent, "open", lambda *a, **k: io.StringIO(), raising=False)
    monkeypatch.setattr(agent.subprocess, "run", lambda args, **kw: ran.append(list(args)))
    new, commit = "https://github.com/BipAgents/BipAgents.git", "c" * 40  # known-public-repos
    assert agent.update_order(2, commit, moves=str(tmp_path / "moves"), home=str(tmp_path), repo=new)
    assert prepared == [(commit, new)]
    assert ran[-1][:2] == ["sudo", "-iu"] and "BIPAGENTS_TO=" + commit in ran[-1]
    assert "BIPAGENTS_TO_REPO=" + new in ran[-1]
    assert ran[-1].index("BIPAGENTS_TO_REPO=" + new) < ran[-1].index("BipAgents/install.sh")
    prepared.clear(), ran.clear()
    assert agent.update_order(2, commit, moves=str(tmp_path / "moves"), home=str(tmp_path))
    assert prepared == [(commit, None)] and not any(a.startswith("BIPAGENTS_TO_REPO") for a in ran[-1])


def test_only_root_may_ask_the_provider_s_metadata_service():
    """The metadata service serves the first-boot script to anyone on the server for its whole life: the places'
    accounts (uid 1000 and up), their containers (rootless: sent as their uid) and root's containers (forwarded) are
    refused, from the first boot on, before any place runs anything; root keeps it (cloud-init, the provider's agents)."""
    text = TEMPLATE.read_text(encoding="utf-8")
    data = yaml.safe_load(text)
    assert "nftables" in data["packages"]
    files = {f["path"]: f["content"] for f in data["write_files"]}
    rules = files["/etc/bipagents/metadata-block.nft"]
    assert rules.startswith("table inet bipagents_metadata\ndelete table inet bipagents_metadata\n")   # reloadable
    assert "meta skuid >= 1000 ip daddr 169.254.0.0/16 reject" in rules
    assert "meta skuid >= 1000 ip6 daddr { fd00:ec2::254, fe80::a9fe:a9fe } reject" in rules
    assert "hook forward" in rules and "ip daddr 169.254.0.0/16 drop" in rules
    assert "flush ruleset" not in rules   # ufw's own tables stay
    unit = files["/etc/systemd/system/bipagents-metadata-block.service"]
    assert "ExecStart=/usr/sbin/nft -f /etc/bipagents/metadata-block.nft" in unit
    assert "Before=network-pre.target" in unit and "WantedBy=sysinit.target" in unit
    commands = data["runcmd"]
    block = commands.index("systemctl enable --now bipagents-metadata-block.service")
    assert commands.index("systemctl daemon-reload") < block
    assert block < commands.index("loginctl enable-linger bip")
    assert block < next(i for i, c in enumerate(commands) if "/install.sh |" in c)


def test_the_first_boot_fetches_the_places_setups_once_with_a_one_time_token(tmp_path):
    """seat-agent.py --bootstrap: the script's one-time token, in IPv4 (the guichet checks the server's address), for
    each place's setup (root's, 0600) and the seat agent's own token, which replaces the one-time one."""
    import os
    import socket
    import urllib.error
    agent = _seat_agent()
    conf = tmp_path / "guichet.json"
    conf.write_text(json.dumps({"url": "https://g.test", "server": "vps-1", "bootstrap": "once" * 11}))
    pair = lambda c: c * 43
    answer = {"server": "vps-1", "token": "t" * 43, "seats": {
        "1": {"v": 1, "pair": pair("a"), "language": "fr", "profile": "solo",
              "backup": {"url": "https://g.test/v1/backup/", "token": "b" * 43}},
        "2": {"v": 1, "pair": pair("c"), "language": "fr", "profile": "solo", "port": 444}}}
    calls = []
    real = socket.getaddrinfo

    def caller(c, method, path, body=None):
        calls.append((c["token"], method, path, socket.getaddrinfo is not real))
        return answer
    assert agent.bootstrap(str(conf), str(tmp_path), caller=caller) == 0
    assert calls == [("once" * 11, "POST", "/v1/server/bootstrap", True)] and socket.getaddrinfo is real
    first, second = tmp_path / "cloud.json", tmp_path / "cloud2.json"
    assert json.loads(first.read_text()) == answer["seats"]["1"] and json.loads(second.read_text())["port"] == 444
    assert all(os.stat(p).st_mode & 0o777 == 0o600 for p in (first, second, conf))
    assert json.loads(conf.read_text()) == {"url": "https://g.test", "token": "t" * 43, "server": "vps-1"}
    # Done before: nothing asked again.
    assert agent.bootstrap(str(conf), str(tmp_path), caller=caller) == 0 and len(calls) == 1
    # Refused (used before, too late, another address, or not recorded yet): asked again, then given up, nothing
    # written.
    folder = tmp_path / "refused"
    conf.write_text(json.dumps({"url": "https://g.test", "server": "vps-1", "bootstrap": "x" * 43}))

    def refusing(*a, **k):
        calls.append("refused")
        raise urllib.error.HTTPError("https://g.test/v1/server/bootstrap", 401, "unknown server", {}, None)
    assert agent.bootstrap(str(conf), str(folder), tries=3, wait=0, caller=refusing) == 1
    assert calls.count("refused") == 3 and not folder.exists() and "bootstrap" in json.loads(conf.read_text())
    # Unreachable: tried again, then given up.
    tries = []

    def down(*a, **k):
        tries.append(1)
        raise OSError("no route")
    assert agent.bootstrap(str(conf), str(folder), tries=3, wait=0, caller=down) == 1 and len(tries) == 3
    # An answer that isn't this server's places: nothing written.
    for wrong in ({"server": "vps-2"}, {"token": "short"}, {"seats": {}}, {"seats": {"2": answer["seats"]["2"]}},
                  {"seats": {"1": dict(answer["seats"]["1"], port=444)}},
                  {"seats": {"1": dict(answer["seats"]["1"], pair="a/b" * 15)}},
                  {"seats": {"1": answer["seats"]["1"], "2": dict(answer["seats"]["2"], port=445)}}):
        assert agent.bootstrap(str(conf), str(folder), caller=lambda *a, **k: dict(answer, **wrong)) == 1
        assert not folder.exists()


def test_the_seat_agent_waits_for_its_token_and_keeps_the_metadata_block(tmp_path, monkeypatch):
    agent = _seat_agent()
    conf = tmp_path / "guichet.json"
    conf.write_text(json.dumps({"url": "https://g.test", "server": "vps-1", "bootstrap": "o" * 43}))
    monkeypatch.setattr(agent, "CONF", str(conf))
    monkeypatch.setattr(agent, "call", lambda *a, **k: (_ for _ in ()).throw(AssertionError("called")))
    assert agent.main([]) == 0   # first boot not finished: no beat with the one-time token
    rules = tmp_path / "block.nft"
    ran = []

    def runner(*args):
        ran.append(args)
        return 1 if args[:2] == ("nft", "list") else 0
    agent.metadata_block(str(rules), runner)
    assert ran == []   # a server installed before it: nothing to load
    rules.write_text("table inet bipagents_metadata\n")
    agent.metadata_block(str(rules), runner)
    assert ran == [("nft", "list", "table", "inet", "bipagents_metadata"), ("nft", "-f", str(rules))]
    ran.clear()
    agent.metadata_block(str(rules), lambda *args: ran.append(args) or 0)
    assert ran == [("nft", "list", "table", "inet", "bipagents_metadata")]   # there: left as it is


class Sshd:
    """A fake `sshd -t` and systemctl for deny_places_ssh: what each was asked, whether /run/sshd was there for the
    check, and what they answer (sshd -t failing always, or only while the places' rule is in)."""

    def __init__(self, rule, run_dir, check=0, without_rule=0, reload=0):
        self.rule, self.run_dir, self.ran = rule, run_dir, []
        self.check, self.without_rule, self.reload = check, without_rule, reload

    def __call__(self, *args):
        import os
        if args == ("/usr/sbin/sshd", "-t"):
            self.ran.append(("sshd -t", os.path.exists(self.rule), os.path.isdir(self.run_dir)))
            return self.check if os.path.exists(self.rule) else self.without_rule
        self.ran.append(args)
        return self.reload


def test_the_seat_agent_has_the_ssh_server_refuse_the_places_and_leaves_it_so(tmp_path, monkeypatch):
    """Alex, 2026-11-26 (security review C1, E1, E3, E7: a place's shell was where the attacks on its neighbours
    started): the server's SSH refuses bip, bip2 ... bip40, its tunnels too (`ssh -N`); the server's own administrator
    account and the move's own sshd (place-move.py, its own settings and `bipmove`) are not concerned. The accounts
    keep their shell this time: root's `sudo -iu` needs it, an agent from before a rollback too. Written once, checked
    by `sshd -t` before sshd reads it, then nothing while it is so."""
    import os
    agent = _seat_agent()
    monkeypatch.setattr(agent, "log", lambda text: None)
    folder = tmp_path / "sshd_config.d"
    folder.mkdir()
    rule, pending, run_dir = folder / "11-bipagents-places.conf", tmp_path / "pending", tmp_path / "run-sshd"
    text = agent.sshd_places()
    denied = next(line for line in text.decode().splitlines() if line.startswith("DenyUsers "))
    assert denied.split()[1:] == ["bip"] + ["bip%d" % n for n in range(2, agent.MAX_SEATS + 1)]
    assert "lab" not in denied.split() and "bipmove" not in denied.split()
    assert agent.SSHD_PLACES == "/etc/ssh/sshd_config.d/11-bipagents-places.conf"
    sshd = Sshd(rule, run_dir)
    assert agent.deny_places_ssh(str(rule), sshd, str(pending), str(run_dir))
    assert sshd.ran == [("sshd -t", True, True), ("systemctl", "try-reload-or-restart", "ssh.service")]
    assert rule.read_bytes() == text and oct(rule.stat().st_mode & 0o777) == "0o644"
    assert os.listdir(folder) == [rule.name] and not pending.exists()   # nothing else left (a .conf would be read)
    sshd.ran.clear()
    assert agent.deny_places_ssh(str(rule), sshd, str(pending), str(run_dir)) and sshd.ran == []   # so: nothing
    # changed by hand: written again
    rule.write_text("DenyUsers nobody\n")
    assert agent.deny_places_ssh(str(rule), sshd, str(pending), str(run_dir)) and rule.read_bytes() == text
    # no OpenSSH server on the server: nothing to write
    assert not agent.deny_places_ssh(str(tmp_path / "none" / "x.conf"), sshd, str(pending), str(run_dir))
    # the agent's own text never says « no login shell »: the accounts keep theirs, and what root runs as them
    code = (ROOT / "installer" / "cloud" / "seat-agent.py").read_text(encoding="utf-8")
    assert "usermod" not in code and "nologin" not in code
    assert '["sudo", "-iu", user, "env"' in code


def test_review_m2_a_rule_file_that_is_not_text_is_written_again_and_never_stops_the_round(tmp_path, monkeypatch):
    agent = _seat_agent()
    monkeypatch.setattr(agent, "log", lambda text: None)
    (tmp_path / "d").mkdir()
    rule = tmp_path / "d" / "11-bipagents-places.conf"
    rule.write_bytes(b"\xff\xfe DenyUsers bip\n")
    sshd = Sshd(rule, tmp_path / "run")
    assert agent.deny_places_ssh(str(rule), sshd, str(tmp_path / "pending"), str(tmp_path / "run"))
    assert rule.read_bytes() == agent.sshd_places()


def test_review_m3_sshd_failing_for_another_reason_keeps_the_rule_and_tries_again(tmp_path, monkeypatch):
    """Ubuntu 24.04's ssh.socket: /run/sshd is missing after a reboot and `sshd -t` fails without it. The folder is
    made first; `sshd -t` failing without the places' rule too says the rule isn't the cause: kept, sshd told again
    next round. Only a rule sshd refuses goes. sshd not told (its reload failing): told again next round."""
    agent = _seat_agent()
    monkeypatch.setattr(agent, "log", lambda text: None)
    (tmp_path / "d").mkdir()
    rule, pending, run_dir = tmp_path / "d" / "11-bipagents-places.conf", tmp_path / "pending", tmp_path / "run-sshd"
    args = (str(rule), str(pending), str(run_dir))

    def deny(sshd):
        return agent.deny_places_ssh(args[0], sshd, args[1], args[2])

    # /run/sshd missing: made before the check
    sshd = Sshd(rule, run_dir)
    assert deny(sshd) and sshd.ran[0] == ("sshd -t", True, True)
    rule.unlink()
    # sshd -t fails with the rule and without it: not the rule's fault, kept, tried again
    sshd = Sshd(rule, run_dir, check=1, without_rule=1)
    assert not deny(sshd)
    assert rule.read_bytes() == agent.sshd_places() and pending.exists()
    assert ("systemctl", "try-reload-or-restart", "ssh.service") not in sshd.ran
    sshd = Sshd(rule, run_dir)   # next round, sshd fine again: the same rule, told now
    assert deny(sshd) and sshd.ran[-1] == ("systemctl", "try-reload-or-restart", "ssh.service") and not pending.exists()
    # sshd -t fails only with the rule: the rule goes, sshd not told
    rule.unlink()
    sshd = Sshd(rule, run_dir, check=1, without_rule=0)
    assert not deny(sshd) and not rule.exists()
    assert sshd.ran == [("sshd -t", True, True), ("sshd -t", False, True)]
    # its reload fails: not done, told again next round although the file is the same
    sshd = Sshd(rule, run_dir, reload=1)
    assert not deny(sshd) and pending.exists()
    sshd = Sshd(rule, run_dir)
    assert deny(sshd) and sshd.ran == [("sshd -t", True, True), ("systemctl", "try-reload-or-restart", "ssh.service")]
    assert not pending.exists()


def test_an_encrypted_place_s_server_is_hardened_before_any_place_runs():
    """Audit 2026-10-27, 19: space-hardening.sh ships in the first-boot files and runs as root, after the swap file
    is made and before any place is installed, whenever a place's setup carries "keys"; a failure installs nothing."""
    script = ROOT / "installer" / "cloud" / "space-hardening.sh"
    data = yaml.safe_load(render("A" * 43))
    files = {f["path"]: f for f in data["write_files"]}
    shipped = files["/usr/local/lib/bipagents/space-hardening.sh"]
    assert shipped["content"] == script.read_text(encoding="utf-8") and shipped["permissions"] == "0755"
    commands = data["runcmd"]
    hardening = next(c for c in commands if "space-hardening.sh" in c)
    assert hardening.startswith("if grep -qsE '\"(vault_)?keys\"' /etc/bipagents/cloud*.json; then bash ")
    assert "|| exit 1" in hardening and "|| true" not in hardening
    swap = next(i for i, c in enumerate(commands) if "mkswap /swapfile" in c)
    install = next(i for i, c in enumerate(commands) if "/install.sh |" in c)
    shared = next(i for i, c in enumerate(commands) if "bipinstall.shared_hermes enable" in c)
    assert swap < commands.index(hardening) < min(install, shared)
    # add-seat.sh (the other places, and any place installed again later): the same, before its account is made.
    seat = (ROOT / "installer" / "cloud" / "add-seat.sh").read_text(encoding="utf-8")
    assert seat.index('space-hardening.sh"') < seat.index("useradd") < seat.index("install.sh")


def test_add_seat_installs_no_encrypted_place_when_the_hardening_fails(tmp_path):
    import shutil
    import subprocess
    lib = tmp_path / "lib"
    lib.mkdir()
    shutil.copy(ROOT / "installer" / "cloud" / "add-seat.sh", lib / "add-seat.sh")
    ran = tmp_path / "ran"
    (lib / "space-hardening.sh").write_text(f"#!/bin/bash\necho hardening >> {ran}\nexit 1\n")
    setup = tmp_path / "cloud2.json"
    setup.write_text(json.dumps({"v": 1, "port": 444, "keys": {"url": "https://k", "grant": "{}", "signature": "s",
                                                                "token": "k" * 43}}))
    result = subprocess.run(["bash", str(lib / "add-seat.sh"), "2", str(setup)], capture_output=True, text=True)
    assert result.returncode == 1 and ran.read_text() == "hardening\n"
    assert "not installed" in result.stderr


def test_the_hardening_script_empties_the_old_swap_and_hides_no_failure():
    text = (ROOT / "installer" / "cloud" / "space-hardening.sh").read_text(encoding="utf-8")
    swap = text[text.index("# Swap"):text.index("# Core dumps")]
    assert "|| true" not in swap
    assert swap.index("swapoff /swapfile") < swap.index("dd if=/dev/zero of=/swapfile") \
        < swap.index("/dev/mapper/bipswap none swap") < swap.index("swapon /dev/mapper/bipswap")
    journal = text[text.index("# The journal"):]
    assert journal.index("Storage=volatile") < journal.index("rm -rf /var/log/journal\n")
    assert '> "$DONE"' in text


def test_reset_hardens_once_and_only_installs_after_hardening(tmp_path, monkeypatch):
    agent = _seat_agent()
    calls = []
    done = tmp_path / "hardened"
    monkeypatch.setattr(agent, "HARDENED", str(done))
    monkeypatch.setattr(agent, "VAULT_TRIED", str(tmp_path / "tried"))
    monkeypatch.setattr(agent, "harden_server", lambda: calls.append("harden") or False)
    monkeypatch.setattr(agent, "reset", lambda *args: calls.append("reset"))
    body = {"action": "reset", "seat": 3, "setup": {"keys": {"enabled": True}}}
    for _ in range(2):
        assert not agent._other_order(body, {"id": 27})
    assert calls == ["harden"]
    done.touch()
    assert agent._other_order(body, {"id": 27})
    assert calls == ["harden", "reset"]


def test_swap_guard_requires_more_than_used_swap_and_512_mib(tmp_path):
    import subprocess
    script = (ROOT / "installer/cloud/space-hardening.sh").read_text()
    guard = script[script.index("check_swap_room()"):script.index("if grep -q '^/swapfile ")]
    meminfo = tmp_path / "meminfo"
    for available, ok in [(0, False), (2097152, False), (2097153, True)]:
        meminfo.write_text(f"MemAvailable: {available} kB\nSwapTotal: 2097152 kB\nSwapFree: 524288 kB\n")
        command = guard.replace("/proc/meminfo", '"$1"') + 'check_swap_room "$1"'
        result = subprocess.run(["bash", "-c", command, "test", str(meminfo)])
        assert (result.returncode == 0) == ok


def test_the_beat_says_whether_the_server_is_hardened(tmp_path):
    agent = _seat_agent()
    meminfo = tmp_path / "meminfo"
    meminfo.write_text("MemTotal:        8000000 kB\n")
    done = tmp_path / "space-hardened"
    assert agent.vitals(str(meminfo), str(tmp_path), str(tmp_path / "up"), str(done))["space_hardened"] is False
    done.write_text("2026-10-28T10:00:00Z\n")
    assert agent.vitals(str(meminfo), str(tmp_path), str(tmp_path / "up"), str(done))["space_hardened"] is True


def test_kerfy_s_card_payments_switch_is_written_where_each_place_s_bridge_reads_it(tmp_path):
    """The beat's answer says, per place, whether the agents' card payments may go on (the guichet's offer_cards.rs,
    `bipguichet cards off`): `{"offer_cards": false}` in the place's own file, root's, outside its home, removed when
    it may again (bridge-rs/src/cards.rs `remote_off`); an older guichet's answer changes nothing."""
    import os
    agent = _seat_agent()
    assert agent.OFFER_CARDS_DIR == "/var/lib/bipagents/offer-cards"
    folder = tmp_path / "offer-cards"
    me = (os.getuid(), os.getgid())
    uids = {1: 1001, 2: 1002, 3: 1003}
    keep = lambda answer: agent.keep_offer_cards(answer, uids, str(folder), me)   # noqa: E731
    keep({"orders": [], "credit": {}})   # an older guichet: nothing made
    assert not folder.exists()
    keep({"offer_cards": {"1": False, "2": True}})   # place 3 left out: no cut
    assert sorted(p.name for p in folder.iterdir()) == ["1001.json"]
    assert json.loads((folder / "1001.json").read_text()) == {"offer_cards": False}
    assert oct((folder / "1001.json").stat().st_mode & 0o777) == "0o644"
    assert oct(folder.stat().st_mode & 0o777) == "0o755"
    # written only when it changes (the bridge reads it again only then)
    before = (folder / "1001.json").stat()
    keep({"offer_cards": {"1": False, "2": True}})
    after = (folder / "1001.json").stat()
    assert (after.st_ino, after.st_mtime_ns) == (before.st_ino, before.st_mtime_ns)
    # only false cuts: anything else is no cut
    keep({"offer_cards": {"1": False, "2": "false", "3": 0}})
    assert sorted(p.name for p in folder.iterdir()) == ["1001.json"]
    # an older guichet again: the cut stays as it is
    keep({"orders": []})
    keep({"offer_cards": None})
    assert (folder / "1001.json").exists()
    # a link put in its stead is replaced, never followed
    target = tmp_path / "elsewhere"
    target.write_text("keep")
    os.symlink(target, folder / "1002.json")
    keep({"offer_cards": {"1": False, "2": False}})
    assert target.read_text() == "keep"
    assert not (folder / "1002.json").is_symlink()
    assert json.loads((folder / "1002.json").read_text()) == {"offer_cards": False}
    # back on: the files removed
    keep({"offer_cards": {"1": True}})
    assert list(folder.iterdir()) == []
    # the folder replaced by a link: never written through it
    elsewhere = tmp_path / "other"
    elsewhere.mkdir()
    folder.rmdir()
    os.symlink(elsewhere, folder)
    keep({"offer_cards": {"1": False}})
    assert list(elsewhere.iterdir()) == [] and folder.is_dir() and not folder.is_symlink()
    assert json.loads((folder / "1001.json").read_text()) == {"offer_cards": False}


def test_a_beat_between_long_orders_keeps_the_card_payments_switch_too(tmp_path, monkeypatch):
    agent = _seat_agent()
    kept = []
    monkeypatch.setattr(agent, "call", lambda *a, **k: {"offer_cards": {"1": False}})
    monkeypatch.setattr(agent, "vitals", lambda: {})
    monkeypatch.setattr(agent, "beat_of", lambda *a, **k: {})
    monkeypatch.setattr(agent, "keep_offer_cards", lambda answer: kept.append(answer))
    agent.Beating({}, {})._beat()
    assert kept == [{"offer_cards": {"1": False}}]


def test_review_a_place_installed_again_leaves_no_cut_behind(tmp_path):
    """Review 18/11 (info): a place installed again gets a new account, another uid (shared_images.py); the cut written
    for its old uid is never removed (only the uids of today's accounts are looked at), and comes back for any later
    account given that uid while an older guichet answers without `offer_cards`."""
    import os
    agent = _seat_agent()
    folder = tmp_path / "offer-cards"
    me = (os.getuid(), os.getgid())
    agent.keep_offer_cards({"offer_cards": {"1": False}}, {1: 1001}, str(folder), me)
    assert (folder / "1001.json").exists()
    # place 1 installed again (new uid 2001), the cut lifted
    agent.keep_offer_cards({"offer_cards": {"1": True}}, {1: 2001}, str(folder), me)
    assert not (folder / "1001.json").exists(), "the old uid's cut stays behind"


def test_the_beat_says_what_each_place_s_bridge_applies_of_the_card_payments_switch(tmp_path):
    """Review 18/11 F2, pass 5: the bridge writes what it applies (`{"off": …, "pid": …}`, every minute); the beat says
    it per place ("cards") only while that process is still a bridge of the place and the file is fresh."""
    import os
    import time
    agent = _seat_agent()
    home = tmp_path / "bip"
    alive = lambda pid, uid: pid == 4242   # noqa: E731
    assert agent.cards_seen(str(home), alive=alive) is None
    seen = home / agent.OFFER_CARDS_SEEN
    seen.parent.mkdir(parents=True)
    seen.write_text('{"off": true, "pid": 4242, "version": "abc123def456"}')
    assert agent.cards_seen(str(home), alive=alive) == "off"
    seen.write_text('{"off": false, "pid": 4242}')
    assert agent.cards_seen(str(home), alive=alive) == "on"
    seen.write_text('{"off": true, "pid": 5151}')   # that bridge stopped
    assert agent.cards_seen(str(home), alive=alive) is None
    for other in ('{"off": "yes", "pid": 4242}', '{"off": true, "pid": true}', '{"off": true}', "[]", "not json", "{}"):
        seen.write_text(other)
        assert agent.cards_seen(str(home), alive=alive) is None, other
    seen.write_text('{"off": true, "pid": 4242}')
    old = time.time() - agent.SEEN_FRESH - 1   # not rewritten for 3 minutes: a bridge that stopped
    os.utime(seen, (old, old))
    assert agent.cards_seen(str(home), alive=alive) is None
    seen.unlink()
    os.symlink(tmp_path / "elsewhere", seen)   # never through a link
    (tmp_path / "elsewhere").write_text('{"off": true, "pid": 4242}')
    assert agent.cards_seen(str(home), alive=alive) is None
    assert agent.OFFER_CARDS_SEEN == ".local/state/bipagents/offer-cards-seen.json"


def test_a_bridge_is_alive_by_its_proc_entry_its_owner_and_its_name(tmp_path):
    agent = _seat_agent()
    import os
    proc = tmp_path / "proc"
    (proc / "77").mkdir(parents=True)
    (proc / "77" / "comm").write_text("bipbridge\n")
    (proc / "78").mkdir()
    (proc / "78" / "comm").write_text("python3\n")
    me = os.getuid()
    assert agent.bridge_alive(77, me, str(proc))
    assert not agent.bridge_alive(77, me + 1, str(proc))   # another account's
    assert not agent.bridge_alive(78, me, str(proc))       # not a bridge
    assert not agent.bridge_alive(79, me, str(proc))       # gone

def test_review2_g1_a_wave_back_to_an_older_bridge_is_never_counted_as_switched(tmp_path):
    """Review 18/11 pass 2, G1 (pass 5 terms): after a cut, a wave back to a bridge older than the switch left the
    « seen » file {"off": true} behind. Now the file names the bridge's process: once it stopped, nothing is said;
    and an update removes the file until the bridge that runs says it again."""
    agent = _seat_agent()
    home = tmp_path / "bip"
    seen = home / agent.OFFER_CARDS_SEEN
    seen.parent.mkdir(parents=True)
    seen.write_text('{"off": true, "pid": 4242, "version": "aaaaaaaaaaaa"}')
    assert agent.cards_seen(str(home), alive=lambda pid, uid: pid == 4242) == "off"
    # the wave back: the newer bridge stopped, the older one never writes the file
    assert agent.cards_seen(str(home), alive=lambda pid, uid: pid == 5151) is None
    # an update removes it, before the place's updater runs
    agent.forget_cards_seen(str(home))
    assert not seen.exists()
    agent.forget_cards_seen(str(home))   # nothing there: fine


def test_the_hardening_installs_the_swap_s_encryption_unit_where_the_distro_splits_it(tmp_path):
    """Lab round trip 19/11: on Debian 13 (every partner's image) systemd 257 ships the crypttab generator in its own
    package, systemd-cryptsetup; with cryptsetup-bin alone « systemd-cryptsetup@bipswap.service not found » stopped
    every new server's first boot (vault_keys or encrypt on). Ubuntu 24.04 has no such package (its systemd has it):
    asked only where the distro has it."""
    import subprocess
    text = (ROOT / "installer" / "cloud" / "space-hardening.sh").read_text(encoding="utf-8")
    block = text[text.index("if command -v apt-get"):]
    block = block[:block.index("\nfi\n") + 4]
    for distro, has_it in (("debian13", True), ("ubuntu2404", False)):
        bin_dir = tmp_path / distro
        bin_dir.mkdir()
        asked = tmp_path / f"{distro}.apt"
        (bin_dir / "apt-get").write_text(f'#!/bin/bash\necho "$@" >> {asked}\n'
                                          # the index of a server hardened long after its first boot: stale until
                                          # fetched again (Review 1, remark)
                                          f'[ "$1" = update ] && touch {asked}.fresh\n'
                                          f'[ "$1" = install ] && [ ! -e {asked}.fresh ] && exit 100\nexit 0\n')
        (bin_dir / "apt-cache").write_text(
            "#!/bin/bash\n" + ('[ "$1 $2" = "show systemd-cryptsetup" ] && exit 0\n' if has_it else "") + "exit 100\n")
        for tool in bin_dir.iterdir():
            tool.chmod(0o755)
        done = subprocess.run(["bash", "-euc", block], capture_output=True, text=True,
                              env={"PATH": f"{bin_dir}:/usr/bin:/bin"})
        assert done.returncode == 0, done.stderr
        lines = asked.read_text().splitlines()
        assert [line.split()[0] for line in lines] == ["install", "update", "install"]   # fetched again, once
        packages = lines[-1].split()
        assert "cryptsetup-bin" in packages
        assert ("systemd-cryptsetup" in packages) == has_it


def test_the_seat_agent_adds_what_a_move_runs_to_older_servers(tmp_path):
    """11/12: the first real repair failed on `rsync: not found` (user-data.yaml never listed it). Each round looks;
    nothing is run when all is there; a stale package index is fetched again once."""
    agent = _seat_agent()
    have = {"apt-get", "ssh", "openssl", "pkill", "findmnt"}
    ran = []

    def runner(*args):
        ran.append(list(args))
        if args[:2] == ("apt-get", "update"):
            have.add("fresh")
        if args[:2] == ("apt-get", "install") and "fresh" in have:
            have.add("rsync")
            return 0
        return 100
    which = lambda name, path=None: "/usr/bin/" + name if name in have else None
    assert agent.move_tools(runner, which) and [a[:2] for a in ran] == [["apt-get", "install"], ["apt-get", "update"],
                                                                        ["apt-get", "install"]]
    assert ran[0][-1] == "rsync" and "openssh-client" not in ran[0]
    ran.clear()
    assert agent.move_tools(runner, which) and ran == []                         # all there: nothing run
    have.discard("apt-get")
    have.discard("rsync")
    assert not agent.move_tools(runner, which) and ran == []                     # no apt-get: said, nothing run


def test_the_seat_agent_reports_rust_engine_health_for_1_3_waves(tmp_path, monkeypatch):
    """N14 (1.2.2 -> 1.3 first wave): the 1.2.2 seat agent already reads Rust places' `/health` so the guichet sees
    `engine: "rust"`, `engine_ok`, `engine_checked_at`, and `hermes: True` while Hermes gateways are stopped."""
    import http.server
    import json
    import threading
    import types

    agent = _seat_agent()
    payload = {"ok": True, "engine": "rust", "engine_ready": True, "engine_checked_at": 1700000123.0}

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            body = json.dumps(payload).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *args):
            pass

    srv = http.server.HTTPServer(("127.0.0.1", 0), Handler)
    port = srv.server_address[1]
    th = threading.Thread(target=srv.serve_forever, daemon=True)
    th.start()
    try:
        rust_home = tmp_path / "bip"
        (rust_home / ".config" / "bipagents").mkdir(parents=True)
        (rust_home / ".config" / "bipagents" / "bridge.toml").write_text(
            f"port = {port}\n[hermes]\nrust_agent = true\n", encoding="utf-8"
        )
        hermes_home = tmp_path / "bip2"
        (hermes_home / ".config" / "bipagents").mkdir(parents=True)
        (hermes_home / ".config" / "bipagents" / "bridge.toml").write_text(
            "port = 8643\n[hermes]\nrust_agent = false\n", encoding="utf-8"
        )

        entries = {
            "bip": types.SimpleNamespace(pw_dir=str(rust_home), pw_uid=1001, pw_gid=1001),
            "bip2": types.SimpleNamespace(pw_dir=str(hermes_home), pw_uid=1002, pw_gid=1002),
        }

        def fake_getpwnam(name):
            if name not in entries:
                raise KeyError(name)
            return entries[name]

        monkeypatch.setattr(agent.pwd, "getpwnam", fake_getpwnam)
        monkeypatch.setattr(agent, "door_open", lambda p: True)
        monkeypatch.setattr(agent, "version", lambda h: "0123456789ab")
        monkeypatch.setattr(agent, "last_backup", lambda u: None)
        monkeypatch.setattr(agent, "used", lambda h: None)
        monkeypatch.setattr(agent, "cards_seen", lambda h, u: None)
        monkeypatch.setattr(agent, "vault_done_of", lambda n: None)
        monkeypatch.setattr(agent, "vault_state", lambda h: {})
        monkeypatch.setattr(agent, "vault_failed", lambda h: None)
        monkeypatch.setattr(agent, "vault_key_service", lambda h: None)
        # Rust place has bipbridge running and NO hermes gateway; Hermes place has hermes gateway running.
        monkeypatch.setattr(
            agent,
            "running",
            lambda uid, names: (uid == 1001 and "bipbridge" in names) or (uid == 1002 and "hermes" in names),
        )

        seats = agent.health()
        assert seats["1"]["engine"] == "rust"
        assert seats["1"]["engine_ok"] is True
        assert seats["1"]["hermes"] is True
        assert seats["1"]["engine_checked_at"] == 1700000123.0
        assert "engine" not in seats["2"]
        assert seats["2"]["hermes"] is True
        assert "engine_ok" not in seats["2"]

        payload["engine_ready"] = False
        seats_down = agent.health()
        assert seats_down["1"]["engine"] == "rust"
        assert seats_down["1"]["engine_ok"] is False
        assert seats_down["1"]["hermes"] is False
    finally:
        srv.shutdown()
        srv.server_close()


def test_the_seat_agent_ignores_recent_switching_and_picks_newer_fallback(tmp_path):
    """N13 + N5: a recent `switching` state (or held update.lock) is not reported as failed, and a newer
    `_rust_switch_fallback` in migrations.json overrides a stale rust-switch.json."""
    import fcntl
    import json
    import time

    agent = _seat_agent()
    now = time.time()
    state = tmp_path / agent.RUST_SWITCH_STATE
    state.parent.mkdir(parents=True)

    # N13: recent `switching` (< 300 s) is an active switch, not a failure
    state.write_text(json.dumps({"state": "switching", "phase": "switching", "at": now - 60}))
    assert agent.rust_switch_beat_fields(str(tmp_path), now=now) == {}

    # N13: stale `switching` (> 300 s) WITH held update.lock is still in progress
    state.write_text(json.dumps({"state": "switching", "phase": "switching", "at": now - 600}))
    lock = tmp_path / agent.RUST_SWITCH_LOCK
    lock.write_text("")
    with open(lock, "r+") as fh:
        fcntl.flock(fh.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        try:
            assert agent.rust_switch_beat_fields(str(tmp_path), now=now) == {}
        finally:
            fcntl.flock(fh.fileno(), fcntl.LOCK_UN)

    # N13: stale `switching` (> 300 s) and lock free IS reported as interrupted
    fields = agent.rust_switch_beat_fields(str(tmp_path), now=now)
    assert fields.get("rust_switch_failed") == "switching: interrupted before verification"

    # N5: newer fallback in migrations.json overrides stale rust-switch.json
    state.write_text(json.dumps({"state": "ok", "at": 10}))
    mig = tmp_path / agent.MIGRATIONS_STATE
    mig.parent.mkdir(parents=True, exist_ok=True)
    mig.write_text(json.dumps({
        "done": [],
        "_rust_switch_fallback": {"state": "failed", "error": "verify: engine dead", "at": 20, "rolled_back": True},
    }))
    fb_fields = agent.rust_switch_beat_fields(str(tmp_path), now=now)
    assert fb_fields == {
        "rust_switch_failed": "verify: engine dead",
        "rust_switch_at": 20.0,
        "rust_rolled_back": True,
    }

    # Newer primary rust-switch.json overrides older fallback
    state.write_text(json.dumps({"state": "ok", "at": 30}))
    assert agent.rust_switch_beat_fields(str(tmp_path), now=now) == {}

    # N5 tie-break: same integer second between switching and fallback picks fallback
    state.write_text(json.dumps({"state": "switching", "phase": "switching", "at": 20}))
    fb_tie = agent.rust_switch_beat_fields(str(tmp_path), now=now)
    assert fb_tie["rust_switch_failed"] == "verify: engine dead"


def test_seat_agent_hermes_beat_skips_health_and_rust_tolerates_transient_slow_health(tmp_path, monkeypatch):
    """S1 + Hermes untouched + S2:
    1. A Hermes seat (rust_agent=false or unreadable bridge.toml) never calls /health and keeps the 1.2.2 beat shape.
    2. A Rust seat whose /health fails transiently on the first try succeeds on retry.
    3. A Rust seat whose /health times out on a beat after a healthy beat keeps its cached healthy checked_at
       instead of flapping down immediately (Guichet enforces ENGINE_FRESH=600s); explicit engine_ready=false
       or stopped bipbridge still reports down immediately."""
    import io
    import json

    agent = _seat_agent()
    hermes_home = tmp_path / "bip_hermes"
    (hermes_home / ".config" / "bipagents").mkdir(parents=True)
    (hermes_home / ".config" / "bipagents" / "bridge.toml").write_text("port = 8643\n[hermes]\nrust_agent = false\n")

    unreadable_home = tmp_path / "bip_unreadable"
    (unreadable_home / ".config" / "bipagents").mkdir(parents=True)
    # No bridge.toml at all (S2: must never fall back to 127.0.0.1:8643)

    rust_home = tmp_path / "bip_rust"
    (rust_home / ".config" / "bipagents").mkdir(parents=True)
    (rust_home / ".config" / "bipagents" / "bridge.toml").write_text("host = \"127.0.0.1\"\nport = 8777\n[hermes]\nrust_agent = true\n")

    calls = []
    mode = {"state": "ok"}

    class FakeResp:
        status = 200
        def __init__(self, body):
            self._buf = io.BytesIO(json.dumps(body).encode("utf-8"))
        def read(self, n=-1):
            return self._buf.read(n)
        def __enter__(self):
            return self
        def __exit__(self, *a):
            return False

    def fake_urlopen(url, timeout=0):
        calls.append((url, timeout))
        if mode["state"] == "flaky_once":
            mode["state"] = "ok"
            raise TimeoutError("slow /health")
        if mode["state"] == "timeout":
            raise TimeoutError("slow /health")
        if mode["state"] == "unhealthy":
            return FakeResp({"ok": True, "engine": "rust", "engine_ready": False, "engine_checked_at": 1700000500.0})
        return FakeResp({"ok": True, "engine": "rust", "engine_ready": True, "engine_checked_at": 1700000200.0})

    monkeypatch.setattr(agent.urllib.request, "urlopen", fake_urlopen)
    monkeypatch.setattr(agent, "running", lambda uid, names: True)
    monkeypatch.setattr(agent.time, "sleep", lambda s: None)

    # 1. Hermes seat & unreadable bridge.toml: ZERO /health calls
    assert agent._bridge_engine_health(str(hermes_home), 1001) == ("hermes", None, None)
    assert agent._bridge_engine_health(str(unreadable_home), 1002) == ("hermes", None, None)
    assert calls == [], f"unexpected /health calls for Hermes seats: {calls}"

    # 2. Rust seat: healthy beat populates cache, timeout >= 6s
    assert agent._bridge_engine_health(str(rust_home), 1003) == ("rust", True, 1700000200.0)
    assert calls[-1][0] == "http://127.0.0.1:8777/health"
    assert calls[-1][1] >= 6

    # 3. Single transient timeout retries and succeeds
    mode["state"] = "flaky_once"
    assert agent._bridge_engine_health(str(rust_home), 1003) == ("rust", True, 1700000200.0)

    # 4. Both attempts time out while bipbridge still runs -> returns cached healthy checked_at (S1)
    mode["state"] = "timeout"
    assert agent._bridge_engine_health(str(rust_home), 1003) == ("rust", True, 1700000200.0)

    # 5. Explicit engine_ready=false clears cache and reports down immediately
    mode["state"] = "unhealthy"
    assert agent._bridge_engine_health(str(rust_home), 1003) == ("rust", False, 1700000500.0)

    # 6. Stopped bipbridge reports down immediately
    mode["state"] = "ok"
    assert agent._bridge_engine_health(str(rust_home), 1003) == ("rust", True, 1700000200.0)
    monkeypatch.setattr(agent, "running", lambda uid, names: False)
    assert agent._bridge_engine_health(str(rust_home), 1003) == ("rust", False, None)


def test_b2_ensure_shared_search_installs_before_pretest_and_wave(tmp_path, monkeypatch):
    """B2 (11-12h): 1.2.2 seat-agent installs server-wide SearXNG once a 1.3 checkout carries bipinstall/search.py."""
    agent = _seat_agent()
    unit = tmp_path / "bipagents-search.service"
    repo_12 = tmp_path / "repo12"
    repo_13 = tmp_path / "repo13"
    (repo_12 / "installer" / "bipinstall").mkdir(parents=True)
    (repo_13 / "installer" / "bipinstall").mkdir(parents=True)
    (repo_13 / "installer" / "bipinstall" / "search.py").write_text("# search\n", encoding="utf-8")

    monkeypatch.setattr(agent, "PRETEST_REPO", str(repo_12))
    monkeypatch.setattr(agent, "SHARED_REPO", str(repo_12))
    calls = []

    class FakeDone:
        returncode = 0

    def fake_run(cmd, **kw):
        if cmd[0] == "systemctl":
            assert cmd == ["systemctl", "is-active", "--quiet", "bipagents-search.service"]
        else:
            calls.append((cmd, kw.get("cwd")))
            unit.write_text("[Unit]\n", encoding="utf-8")
        return FakeDone()

    # 1.2 checkout without search.py -> safe no-op
    assert agent.ensure_shared_search(repo=str(repo_12), runner=fake_run, unit_path=str(unit)) is False
    assert calls == []

    # 1.3 pretest/wave checkout with search.py -> runs bipinstall.search ensure --system
    log_file = tmp_path / "search.log"
    orig_open = open
    monkeypatch.setattr(
        "builtins.open",
        lambda path, mode="r", *a, **kw: orig_open(log_file if path == "/var/log/bipagents-search.log" else path, mode, *a, **kw),
    )
    assert agent.ensure_shared_search(repo=str(repo_13), runner=fake_run, unit_path=str(unit)) is True
    assert calls == [(["python3", "-m", "bipinstall.search", "ensure", "--system", "--strict"], str(repo_13))]

    # A recent check and an active systemd unit -> no new search
    unit.write_text("[Unit]\n", encoding="utf-8")
    assert agent.ensure_shared_search(repo=str(repo_13), runner=fake_run, unit_path=str(unit)) is False
    assert len(calls) == 1


def test_s1_bis_last_rust_health_persists_across_oneshot_rounds(tmp_path, monkeypatch):
    """S1-bis: last healthy engine_checked_at persists on disk across separate seat-agent rounds,
    while a genuinely closed port (ConnectionRefused) or stopped bridge still reports down immediately."""
    import http.server
    import threading
    import time

    state = {"delay": 0.0}

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            time.sleep(state["delay"])
            body = json.dumps({"ok": True, "engine": "rust", "engine_ready": True,
                               "engine_checked_at": 1700000200.0}).encode()
            try:
                self.send_response(200)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            except OSError:
                pass

        def log_message(self, *a):
            pass

    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    try:
        home = tmp_path / "bip1"
        (home / ".config" / "bipagents").mkdir(parents=True)
        (home / ".config" / "bipagents" / "bridge.toml").write_text(
            f'host = "127.0.0.1"\nport = {srv.server_address[1]}\n[hermes]\nrust_agent = true\n',
            encoding="utf-8",
        )
        cache_file = str(tmp_path / "rust-health.json")

        # Round 1: healthy check writes disk cache.
        r1 = _seat_agent()
        monkeypatch.setattr(r1, "running", lambda uid, names: True)
        monkeypatch.setattr(r1, "RUST_HEALTH_TIMEOUT", 0.3)
        assert r1._bridge_engine_health(str(home), 1001, state_path=cache_file) == ("rust", True, 1700000200.0)

        # Round 2 (fresh module = fresh oneshot process): /health times out while bridge runs -> uses disk cache!
        state["delay"] = 0.6
        r2 = _seat_agent()
        monkeypatch.setattr(r2, "running", lambda uid, names: True)
        monkeypatch.setattr(r2, "RUST_HEALTH_TIMEOUT", 0.2)
        assert r2._bridge_engine_health(str(home), 1001, state_path=cache_file) == ("rust", True, 1700000200.0)
    finally:
        port = srv.server_address[1]
        srv.shutdown()
        srv.server_close()

    # Round 3: port actually closed (ConnectionRefused) -> MUST report down immediately & clear cache!
    r3 = _seat_agent()
    monkeypatch.setattr(r3, "running", lambda uid, names: True)
    assert r3._bridge_engine_health(str(home), 1001, state_path=cache_file) == ("rust", False, None)


def test_shared_search_round_checks_every_seat_after_a_hermes_place(tmp_path, monkeypatch):
    """The periodic search check sees a Rust place or a switch even when the first place runs Hermes."""
    from types import SimpleNamespace

    agent = _seat_agent()
    homes = {agent.account(n): tmp_path / f"seat{n}" for n in (1, 2)}
    monkeypatch.setattr(agent.pwd, "getpwnam", lambda user: SimpleNamespace(pw_dir=str(homes[user])))
    for home in homes.values():
        folder = home / ".config" / "bipagents"
        folder.mkdir(parents=True)
        (folder / "bridge.toml").write_text("[hermes]\nrust_agent = false\n")
    second = homes[agent.account(2)]
    config = second / ".config" / "bipagents" / "bridge.toml"
    config.write_text("[hermes]\nrust_agent = true\n")
    assert agent._any_rust_place_or_switch() is True
    config.write_text("[hermes]\nrust_agent = false\n")
    assert agent._any_rust_place_or_switch() is False

    record = second / agent.RUST_SWITCH_STATE
    record.parent.mkdir(parents=True)
    monkeypatch.setattr(agent.time, "time", lambda: 101)
    record.write_text(json.dumps({"state": "switching", "at": 100}))
    assert agent._any_rust_place_or_switch() is True
    # A newer fallback record supersedes the stale switch in progress.
    migrations = second / agent.MIGRATIONS_STATE
    migrations.parent.mkdir(parents=True)
    migrations.write_text(json.dumps({"_rust_switch_fallback": {"state": "failed", "at": 200}}))
    assert agent._any_rust_place_or_switch() is False


def test_d4_retry_search_only_for_the_active_pretest_version(tmp_path, monkeypatch):
    from types import SimpleNamespace

    agent = _seat_agent()
    shared, pre, home = (tmp_path / name for name in ("shared", "pretest", "seat"))
    monkeypatch.setattr(agent, "SHARED_REPO", str(shared))
    monkeypatch.setattr(agent, "PRETEST_REPO", str(pre))
    monkeypatch.setattr(agent, "MAX_SEATS", 1)
    monkeypatch.setattr(agent.pwd, "getpwnam", lambda user: SimpleNamespace(pw_dir=str(home)))
    for root in (pre, shared):
        (root / "installer/bipinstall").mkdir(parents=True)
    (pre / "installer/bipinstall/search.py").touch()
    (pre / ".git").mkdir()
    (pre / ".git/HEAD").write_text("a" * 40 + "\n")
    (home / "BipAgents/.git").mkdir(parents=True)
    head = home / "BipAgents/.git/HEAD"
    head.write_text("a" * 40 + "\n")
    config = home / ".config/bipagents/bridge.toml"
    config.parent.mkdir(parents=True)
    config.write_text("[hermes]\nrust_agent = false\n")
    assert agent._shared_search_round_repo() is None
    config.write_text("[hermes]\nrust_agent = true\n")
    assert agent._shared_search_round_repo() == str(pre)
    head.write_text("b" * 40 + "\n")
    assert agent._shared_search_round_repo() is None  # leftover checkout
    (shared / "installer/bipinstall/search.py").touch()
    assert agent._shared_search_round_repo() == str(shared)


def test_d5_state_files_are_local_to_each_test(tmp_path, monkeypatch):
    agent = _seat_agent()
    for state in (agent.SHARED_SEARCH_STATE, agent.RUST_HEALTH_STATE):
        assert Path(agent._state_file(state)) == tmp_path / "seat-state" / Path(state).name
    monkeypatch.delenv("BIPAGENTS_STATE_DIR")
    assert agent._state_file(agent.RUST_HEALTH_STATE) == agent.RUST_HEALTH_STATE


def test_d6_concurrent_health_checks_preserve_each_seat(tmp_path, monkeypatch):
    from concurrent.futures import ThreadPoolExecutor

    agent = _seat_agent()
    path = tmp_path / "rust-health.json"
    temps = []
    replace = agent.os.replace

    def record(src, dst):
        temps.append(src)
        replace(src, dst)

    monkeypatch.setattr(agent.os, "replace", record)
    with ThreadPoolExecutor(max_workers=2) as pool:
        list(pool.map(lambda i: agent._set_last_rust_health(f"seat{i}", i, str(path)), range(1, 21)))
    assert len(set(temps)) == 20
    assert json.loads(path.read_text()) == {f"seat{i}": i for i in range(1, 21)}
    assert path.stat().st_mode & 0o777 == 0o600
    assert all(not Path(temp).exists() for temp in temps)


def test_d7_an_interrupted_switch_no_longer_needs_search(tmp_path, monkeypatch):
    from types import SimpleNamespace

    agent = _seat_agent()
    monkeypatch.setattr(agent, "MAX_SEATS", 1)
    monkeypatch.setattr(agent.pwd, "getpwnam", lambda user: SimpleNamespace(pw_dir=str(tmp_path)))
    record = tmp_path / agent.RUST_SWITCH_STATE
    record.parent.mkdir(parents=True)
    record.write_text(json.dumps({"state": "switching", "at": 100}))
    monkeypatch.setattr(agent.time, "time", lambda: 101 + agent.RUST_SWITCH_GRACE)
    assert agent.rust_switch_failed(str(tmp_path)) == "switching: interrupted before verification"
    assert not agent._any_rust_place_or_switch()
    monkeypatch.setattr(agent, "_rust_switch_lock_held", lambda home: True)
    assert agent._any_rust_place_or_switch()
    assert not agent.rust_switch_failed(str(tmp_path))


def test_b2_backoff_and_d3_ignore_leftover_pretest_repo(tmp_path, monkeypatch):
    """B2/D1 backoff (up to 1 h on periodic failure; force=True always retries) + D3 (never fall back to PRETEST_REPO)."""
    agent = _seat_agent()
    shared = tmp_path / "repo"
    pre = tmp_path / "repo-pretest"
    (shared / "installer" / "bipinstall").mkdir(parents=True)
    (pre / "installer" / "bipinstall").mkdir(parents=True)
    (pre / "installer" / "bipinstall" / "search.py").write_text("# 1.3 pretest\n", encoding="utf-8")
    monkeypatch.setattr(agent, "SHARED_REPO", str(shared))
    monkeypatch.setattr(agent, "PRETEST_REPO", str(pre))

    log_file = tmp_path / "search.log"
    state_file = str(tmp_path / "search-state.json")
    unit = str(tmp_path / "unit")
    orig_open = open
    monkeypatch.setattr(
        "builtins.open",
        lambda path, mode="r", *a, **kw: orig_open(log_file if path == "/var/log/bipagents-search.log" else path, mode, *a, **kw),
    )

    calls = []

    class Failed:
        returncode = 1

    # D3: leftover 1.3 PRETEST_REPO MUST NOT trigger install when checking SHARED_REPO (1.2.2)
    assert agent.ensure_shared_search(
        repo=str(shared),
        runner=lambda cmd, **k: (calls.append(k["cwd"]), Failed())[1],
        unit_path=unit,
        state_path=state_file,
    ) is False
    assert calls == []

    # B2: when SHARED_REPO is 1.3 and install fails, periodic retries (force=False) back off;
    # explicit wave/pretest orders (force=True) still retry immediately.
    (shared / "installer" / "bipinstall" / "search.py").write_text("# 1.3\n", encoding="utf-8")
    assert agent.ensure_shared_search(
        repo=str(shared),
        runner=lambda cmd, **k: (calls.append(k["cwd"]), Failed())[1],
        unit_path=unit,
        force=False,
        state_path=state_file,
        now=1000.0,
    ) is False
    assert len(calls) == 1
    # 2 minutes later: skipped by initial backoff.
    assert agent.ensure_shared_search(
        repo=str(shared),
        runner=lambda cmd, **k: (calls.append(k["cwd"]), Failed())[1],
        unit_path=unit,
        force=False,
        state_path=state_file,
        now=1120.0,
    ) is False
    assert len(calls) == 1
    # Explicit wave order (force=True): retries immediately despite backoff!
    assert agent.ensure_shared_search(
        repo=str(shared),
        runner=lambda cmd, **k: (calls.append(k["cwd"]), Failed())[1],
        unit_path=unit,
        force=True,
        state_path=state_file,
        now=1120.0,
    ) is False
    assert len(calls) == 2
    # After 1 hour (3601 s later): periodic retry runs again!
    assert agent.ensure_shared_search(
        repo=str(shared),
        runner=lambda cmd, **k: (calls.append(k["cwd"]), Failed())[1],
        unit_path=unit,
        force=False,
        state_path=state_file,
        now=4721.0,
    ) is False
    assert len(calls) == 3


def test_interrupted_first_pretest_only_resumes_for_its_revision(tmp_path, monkeypatch):
    """No Rust place yet. A matching pretest must recover, a stale checkout must never be used."""
    from types import SimpleNamespace
    import io
    import pytest
    import subprocess

    agent = _seat_agent()
    shared, pre, home = (tmp_path / name for name in ("shared", "pretest", "seat"))
    monkeypatch.setattr(agent, "SHARED_REPO", str(shared))
    monkeypatch.setattr(agent, "PRETEST_REPO", str(pre))
    monkeypatch.setattr(agent, "MAX_SEATS", 1)
    monkeypatch.setattr(agent.pwd, "getpwnam", lambda user: SimpleNamespace(pw_dir=str(home)))
    orig_open = open
    monkeypatch.setattr(agent, "open", lambda name, *a, **k: (
        io.StringIO() if name == "/var/log/bipagents-search.log" else orig_open(name, *a, **k)), raising=False)
    (pre / "installer/bipinstall").mkdir(parents=True)
    (pre / "installer/bipinstall/search.py").touch()
    (pre / ".git").mkdir()
    (home / "BipAgents/.git").mkdir(parents=True)
    seat_head = home / "BipAgents/.git/HEAD"
    seat_head.write_text("a" * 40)
    ref = pre / ".git/HEAD"
    ref.write_text("a" * 40)
    unit = tmp_path / "unit"

    def interrupted(*a, **kw):
        raise KeyboardInterrupt

    assert not agent._any_rust_place_or_switch()
    with pytest.raises(KeyboardInterrupt):
        agent.ensure_shared_search(str(pre), runner=interrupted, unit_path=unit, force=True, now=1000)
    assert agent._shared_search_round_repo() == str(pre)
    seat_head.write_text("a" * 39 + "b")  # the 12-character display version is identical
    assert agent._shared_search_round_repo() is None
    ref.write_text("b" * 40)
    assert agent._shared_search_round_repo() is None
    ref.write_text("a" * 40)
    seat_head.write_text("a" * 40)
    assert not agent.ensure_shared_search(agent._shared_search_round_repo(), runner=interrupted, unit_path=unit, now=1001)

    def done(argv, **kw):
        unit.touch()
        return subprocess.CompletedProcess(argv, 0)
    assert agent.ensure_shared_search(agent._shared_search_round_repo(), runner=done, unit_path=unit, now=5000)
    assert agent._shared_search_round_repo() is None
