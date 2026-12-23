import hashlib
import io
import subprocess
import tarfile

import pytest

from bipinstall import rustbridge


def archive(files):
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w:gz") as tar:
        for name, data in files.items():
            info = tarfile.TarInfo(name)
            info.size = len(data)
            tar.addfile(info, io.BytesIO(data))
    return raw.getvalue()


def test_the_release_key_is_the_workflows_hash_of_the_sources(tmp_path):
    repo = tmp_path / "repo"
    (repo / "bridge-rs" / "src").mkdir(parents=True)
    (repo / "bridge-rs" / "assets").mkdir(parents=True)
    (repo / "bridge-rs" / "src" / "main.rs").write_text("fn main() {}\n")
    (repo / "bridge-rs" / "assets" / "agent_templates.yaml").write_text("[]\n")
    (repo / "bridge").mkdir()
    (repo / "bridge" / "README.md").write_text("docs\n")   # outside bridge-rs: not in the key
    git = lambda *a: subprocess.run(["git", "-C", str(repo), *a], check=True, capture_output=True, text=True).stdout
    git("init", "-q"); git("add", "."); git("-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", "x")
    tree = git("rev-parse", "HEAD:bridge-rs").strip()
    # The workflow: printf '%s' "$(git rev-parse HEAD:bridge-rs)" | sha256sum | cut -c1-12
    assert rustbridge.key(repo) == hashlib.sha256(tree.encode()).hexdigest()[:12]
    shell = subprocess.run(["sh", "-c", "printf '%s' \"$(git -C \"$1\" rev-parse HEAD:bridge-rs)\" | shasum -a 256 2>/dev/null "
                            "|| printf '%s' \"$(git -C \"$1\" rev-parse HEAD:bridge-rs)\" | sha256sum", "sh", str(repo)],
                           capture_output=True, text=True).stdout
    assert shell[:12] == rustbridge.key(repo)
    assert rustbridge.key(tmp_path) is None   # not a checkout with bridge-rs


def test_each_machine_gets_its_archive():
    assert rustbridge.asset("Linux", "x86_64") == "bipbridge-linux-x86_64.tar.gz"   # servers, and Windows' WSL2
    assert rustbridge.asset("Linux", "aarch64") == "bipbridge-linux-aarch64.tar.gz"
    assert rustbridge.asset("Darwin", "arm64") == "bipbridge-macos-universal.tar.gz"
    assert rustbridge.asset("Windows", "AMD64") is None


def signed_release(signer, sums: bytes, archive: bytes, asked=None):
    """A release's opener: its SHA256SUMS signed by the pinned key, the archive for anything else."""
    def opener(url):
        if asked is not None:
            asked.append(url)
        if url.endswith("/SHA256SUMS"):
            return sums
        if url.endswith("/SHA256SUMS.minisig"):
            return signer.sign(sums, comment=f"BipAgents {url.split('/')[-2]} built from cccccccccccc")
        return archive
    return opener


@pytest.mark.parametrize("linked_share", [False, True])
def test_binaries_are_checked_against_the_release_then_kept_two_versions(tmp_path, signer, linked_share):
    if linked_share:
        (tmp_path / ".local").mkdir()
        (tmp_path / "storage").mkdir()
        (tmp_path / ".local/share").symlink_to(tmp_path / "storage")
    name = "bipbridge-linux-x86_64.tar.gz"
    good = archive({"bipbridge": b"\x7fELF bridge", "bip-browser-mcp": b"\x7fELF mcp", "../evil": b"no"})
    asked = []
    opener = signed_release(signer, f"{hashlib.sha256(good).hexdigest()}  {name}\n".encode(), good, asked)

    path = rustbridge.fetch(tmp_path, "abc123def456", name, opener)
    assert path.read_bytes() == b"\x7fELF bridge" and path.stat().st_mode & 0o111
    assert (path.parent / "bip-browser-mcp").exists() and not (tmp_path / "evil").exists()
    assert asked[0] == "https://github.com/BipAgents/BipAgents/releases/download/bridge-abc123def456/SHA256SUMS"
    assert asked[2] == "https://github.com/BipAgents/BipAgents/releases/download/bridge-abc123def456/SHA256SUMS.minisig"
    with pytest.raises(rustbridge.RustBridgeError, match="doesn't match"):   # signed sums, another archive
        rustbridge.fetch(tmp_path, "000000000002", name, signed_release(signer, b"0" * 64 + f"  {name}".encode(), good))
    with pytest.raises(rustbridge.RustBridgeError, match="isn't out yet"):
        rustbridge.fetch(tmp_path, "000000000003", name, lambda url: (_ for _ in ()).throw(OSError("404")))
    for release in ("000000000004", "000000000005"):
        rustbridge.fetch(tmp_path, release, name, opener)
    kept = sorted(p.name for p in (tmp_path / rustbridge.BINARIES).iterdir())
    assert len(kept) == rustbridge.KEEP and "000000000005" in kept


def test_the_service_runs_this_checkout_s_binary(tmp_path, monkeypatch):
    monkeypatch.setattr(rustbridge, "key", lambda repo=None: "abc123def456")
    repo = tmp_path / "BipAgents"
    binary = rustbridge.binary(tmp_path, "abc123def456")
    assert rustbridge.program(tmp_path, repo) == [str(binary), "serve"]
    assert rustbridge.cli(tmp_path, repo) == [str(binary)]
    unit = tmp_path / ".config" / "systemd" / "user" / "bipagents-bridge.service"
    unit.parent.mkdir(parents=True)
    unit.write_text("[Service]\nWorkingDirectory=/x\nExecStart=/x/bin/bipbridge serve\nRestart=on-failure\n")
    monkeypatch.setattr(rustbridge.sys, "platform", "linux")
    assert rustbridge.rewrite_service(tmp_path, rustbridge.program(tmp_path, repo)) == unit
    assert f"ExecStart={binary} serve\n" in unit.read_text() and "Restart=on-failure" in unit.read_text()


def test_an_update_before_the_release_is_seen_as_missed(tmp_path, monkeypatch):
    monkeypatch.setattr(rustbridge, "key", lambda repo=None: "abc123def456")
    assert rustbridge.missed(tmp_path, tmp_path)   # `bipagents update` fetches it at its next run, even with no news
    binary = rustbridge.binary(tmp_path, "abc123def456")
    binary.parent.mkdir(parents=True)
    binary.write_text("")
    assert not rustbridge.missed(tmp_path, tmp_path)
    monkeypatch.setattr(rustbridge, "key", lambda repo=None: None)
    assert not rustbridge.missed(tmp_path, tmp_path)


def test_ensure_fetches_or_says_why_not(tmp_path, monkeypatch):
    from bipinstall import hermes
    monkeypatch.setattr(rustbridge, "key", lambda repo=None: "abc123def456")
    monkeypatch.delenv(rustbridge.BUILD, raising=False)
    runner = hermes.Runner(dry=True)
    assert rustbridge.ensure(tmp_path, tmp_path, runner) == rustbridge.binary(tmp_path, "abc123def456")
    assert runner.log[-1].startswith("fetch the bridge abc123def456 from https://github.com/")   # a dry run: said only
    monkeypatch.setattr(rustbridge, "asset", lambda: None)
    with pytest.raises(rustbridge.RustBridgeError, match="ready-made builds"):
        rustbridge.ensure(tmp_path, tmp_path)
    built = tmp_path / "target" / "release"
    built.mkdir(parents=True)
    (built / "bipbridge").write_bytes(b"bridge")
    (built / "bip-browser-mcp").write_bytes(b"mcp")
    (built / "bip-egress").write_bytes(b"egress")
    monkeypatch.setenv(rustbridge.BUILD, str(built))   # a machine with no build of ours: one made on it
    path = rustbridge.ensure(tmp_path, tmp_path)
    assert path.read_bytes() == b"bridge" and (path.parent / "bip-browser-mcp").read_bytes() == b"mcp"
    assert (path.parent / "bip-egress").read_bytes() == b"egress"
    monkeypatch.setattr(rustbridge, "key", lambda repo=None: None)
    with pytest.raises(rustbridge.RustBridgeError, match="git checkout"):
        rustbridge.ensure(tmp_path, tmp_path)


def test_the_command_line_uses_the_newest_bridge_here_until_this_version_s_is_fetched(tmp_path, monkeypatch):
    """2026-10-26, Chi: `bipagents qr` after an update that ran before the release was out found no binary."""
    import os
    import time
    monkeypatch.setattr(rustbridge, "key", lambda repo: "new000000000")
    assert rustbridge.cli(tmp_path)[0].endswith("new000000000/bipbridge")      # nothing here at all: as before
    for name, age in (("old111111111", 200), ("mid222222222", 100)):
        exe = tmp_path / rustbridge.BINARIES / name / "bipbridge"
        exe.parent.mkdir(parents=True)
        exe.write_text("")
        os.utime(exe, (time.time() - age, time.time() - age))
    assert rustbridge.cli(tmp_path) == [str(tmp_path / rustbridge.BINARIES / "mid222222222" / "bipbridge")]
    fresh = tmp_path / rustbridge.BINARIES / "new000000000" / "bipbridge"
    fresh.parent.mkdir(parents=True)
    fresh.write_text("")
    assert rustbridge.cli(tmp_path) == [str(fresh)]


def history(tmp_path):
    """A checkout of three versions: v1 and v2 change bridge-rs/, v3 only the docs (same bridge as v2)."""
    repo = tmp_path / "BipAgents"
    (repo / "bridge-rs").mkdir(parents=True)
    git = lambda *a: subprocess.run(["git", "-C", str(repo), *a], check=True, capture_output=True, text=True).stdout
    git("init", "-q", "-b", "main")
    commits = []
    for n, (path, text) in enumerate([("bridge-rs/main.rs", "v1"), ("bridge-rs/main.rs", "v2"), ("README.md", "v3")]):
        (repo / path).write_text(text)
        git("add", ".")
        git("-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", f"v{n + 1}")
        commits.append(git("rev-parse", "HEAD").strip())
    return repo, commits, git


def test_a_new_install_takes_the_newest_version_whose_bridge_is_out(tmp_path, monkeypatch):
    """Real-day bench 2026-10-28: the public main's bridge release had failed in CI and every new install of the offer
    stopped at step 3/5 (« the bridge of this version isn't out yet »)."""
    from bipinstall import checkout
    repo, (v1, v2, v3), git = history(tmp_path)
    keys = {c: rustbridge.key_at(repo, c) for c in (v1, v2, v3)}
    assert keys[v2] == keys[v3] != keys[v1]
    out = {keys[v1]}
    asked = []

    def opener(url):
        asked.append(url)
        if not any(f"bridge-{k}/SHA256SUMS" in url for k in out):
            raise OSError("404")
        return b""

    # the newest whose bridge is out; a bridge shared by two commits is asked about once
    monkeypatch.setattr(rustbridge, "asset", lambda: "bipbridge-linux-x86_64.tar.gz")
    assert rustbridge.newest_released(repo, opener) == v1
    assert len(asked) == 2
    out.add(keys[v2])
    assert rustbridge.newest_released(repo, opener) == v3
    # before the install: moved back only when HEAD's bridge isn't out, and only an install's clean checkout
    monkeypatch.delenv(rustbridge.BUILD, raising=False)
    monkeypatch.setattr(checkout, "is_install_clone", lambda repo: True)
    assert rustbridge.pick_released(repo, opener) == "" and git("rev-parse", "HEAD").strip() == v3
    out.discard(keys[v2])
    (repo / "README.md").write_text("changed by hand")
    assert rustbridge.pick_released(repo, opener) == "" and git("rev-parse", "HEAD").strip() == v3
    git("checkout", "--", "README.md")
    said = rustbridge.pick_released(repo, opener)
    assert git("rev-parse", "HEAD").strip() == v1 and git("rev-parse", "--abbrev-ref", "HEAD").strip() == "main"
    assert "installing the one before" in said and keys[v1] in said
    # none out: nothing changes, the install goes on and says why if it stops
    git("checkout", "-q", "-B", "main", v3)
    out.clear()
    assert "isn't out yet" in rustbridge.pick_released(repo, opener) and git("rev-parse", "HEAD").strip() == v3
    # a machine with its own build, or none of ours: never moved
    monkeypatch.setenv(rustbridge.BUILD, "/somewhere")
    assert rustbridge.pick_released(repo, opener) == ""


# -- the release's two sides: Linux first, the Mac's build added later (23/12) ---------------------------------------

LINUX, MAC = "bipbridge-linux-x86_64.tar.gz", rustbridge.MACOS
PROGRAM = {LINUX: archive({"bipbridge": b"\x7fELF linux"}), MAC: archive({"bipbridge": b"mach-o universal"})}


def sums(*names):
    return "".join(f"{hashlib.sha256(PROGRAM[n]).hexdigest()}  {n}\n" for n in names).encode()


def release_of(signer, *lists, key="r1"):
    """An opener on the release `bridge-<key>` holding these (list of sums, the archives it names), each signed."""
    files = {}
    for name, archives in lists:
        files.update({n: PROGRAM[n] for n in archives})
        files[name] = sums(*archives)
        files[f"{name}.minisig"] = signer.sign(files[name], comment=f"BipAgents bridge-{key} built from cccccccccccc")

    def opener(url):
        name = url.rsplit("/", 1)[1]
        if name not in files:
            raise OSError("HTTP Error 404: Not Found")
        return files[name]
    return files, opener


def on(monkeypatch, name):
    monkeypatch.setattr(rustbridge, "asset", lambda: name)


def test_linux_out_alone_serves_linux_and_a_mac_keeps_its_version(tmp_path, monkeypatch, signer):
    files, opener = release_of(signer, ("SHA256SUMS", [LINUX]))
    on(monkeypatch, LINUX)
    assert rustbridge.released("r1", opener)
    assert rustbridge.fetch(tmp_path, "r1", LINUX, opener).read_bytes() == b"\x7fELF linux"
    on(monkeypatch, MAC)
    assert not rustbridge.released("r2", opener)
    with pytest.raises(rustbridge.RustBridgeError, match="isn't out yet"):   # what keep_in_step waits on, then keeps
        rustbridge.fetch(tmp_path, "r2", MAC, opener)
    files[MAC] = PROGRAM[MAC]   # its archive on its way up, its sums not there yet: still not out
    assert not rustbridge.released("r2", opener)
    with pytest.raises(rustbridge.RustBridgeError, match="isn't out yet"):
        rustbridge.fetch(tmp_path, "r2", MAC, opener)
    assert not rustbridge.binary(tmp_path, "r2").exists()


def test_both_sides_out_each_machine_reads_its_own(tmp_path, monkeypatch, signer):
    _, opener = release_of(signer, ("SHA256SUMS", [LINUX]), ("SHA256SUMS-macos", [MAC]))
    for name, program in ((LINUX, b"\x7fELF linux"), (MAC, b"mach-o universal")):
        on(monkeypatch, name)
        assert rustbridge.released("r1", opener)
        assert rustbridge.fetch(tmp_path / name, "r1", name, opener).read_bytes() == program


def test_a_mac_takes_a_release_up_to_1_3_1_from_its_one_list(tmp_path, monkeypatch, signer):
    _, opener = release_of(signer, ("SHA256SUMS", [LINUX, MAC]))
    on(monkeypatch, MAC)
    assert rustbridge.released("r1", opener)
    assert rustbridge.fetch(tmp_path, "r1", MAC, opener).read_bytes() == b"mach-o universal"


def test_the_mac_side_out_alone_is_not_out_for_linux(tmp_path, monkeypatch, signer):
    _, opener = release_of(signer, ("SHA256SUMS-macos", [MAC]))
    on(monkeypatch, LINUX)
    assert not rustbridge.released("r1", opener)
    with pytest.raises(rustbridge.RustBridgeError, match="isn't out yet"):
        rustbridge.fetch(tmp_path, "r1", LINUX, opener)


def test_nothing_unsigned_or_of_the_other_side_is_installed(tmp_path, signer):
    from release_signing import Key
    both = (("SHA256SUMS", [LINUX]), ("SHA256SUMS-macos", [MAC]))

    def refused(name, why, change):
        files, opener = release_of(signer, *both)
        change(files)
        with pytest.raises(rustbridge.RustBridgeError, match=why):
            rustbridge.fetch(tmp_path, "r1", name, opener)
        assert not rustbridge.binary(tmp_path, "r1").exists()

    refused(MAC, "no SHA256SUMS-macos.minisig", lambda f: f.pop("SHA256SUMS-macos.minisig"))
    refused(MAC, "SHA256SUMS-macos aren't signed",
            lambda f: f.update({"SHA256SUMS-macos.minisig": Key().sign(f["SHA256SUMS-macos"])}))
    refused(MAC, "SHA256SUMS-macos aren't signed",   # its own sums, the Linux list's signature
            lambda f: f.update({"SHA256SUMS-macos.minisig": f["SHA256SUMS.minisig"]}))

    def swap(one, other):
        return lambda f: f.update({one: f[other], f"{one}.minisig": f[f"{other}.minisig"]})
    # the other side's list, signed by the right key: it doesn't name this machine's archive
    refused(MAC, "doesn't match the release's SHA256SUMS-macos", swap("SHA256SUMS-macos", "SHA256SUMS"))
    refused(LINUX, "doesn't match the release's SHA256SUMS", swap("SHA256SUMS", "SHA256SUMS-macos"))
    # another archive under the right name (the Linux one, whose hash is in the other list)
    refused(MAC, "doesn't match", lambda f: f.update({MAC: PROGRAM[LINUX]}))
    refused(LINUX, "doesn't match", lambda f: f.update({LINUX: PROGRAM[MAC]}))


@pytest.mark.parametrize("name", [LINUX, MAC])
def test_an_older_signed_release_put_back_under_a_new_key_is_refused(tmp_path, signer, name):
    """Review of 23/12: whoever can write to the releases could serve an old bridge, its signature and all."""
    for lists in ((("SHA256SUMS", [LINUX]), ("SHA256SUMS-macos", [MAC])), (("SHA256SUMS", [LINUX, MAC]),)):
        _, opener = release_of(signer, *lists, key="old")
        assert rustbridge.fetch(tmp_path / "old", "old", name, opener).exists()
        with pytest.raises(rustbridge.RustBridgeError, match="signed for another release than bridge-new"):
            rustbridge.fetch(tmp_path, "new", name, opener)
        assert not rustbridge.binary(tmp_path, "new").exists()


def test_a_new_mac_install_finds_the_last_version_built_for_it_far_behind(tmp_path, monkeypatch):
    """Review of 23/12: twelve bridges published for Linux before one was for the Mac, the search stopped at eight."""
    repo = tmp_path / "BipAgents"
    (repo / "bridge-rs").mkdir(parents=True)
    git = lambda *a: subprocess.run(["git", "-C", str(repo), "-c", "user.email=t@t", "-c", "user.name=t", *a],
                                    check=True, capture_output=True, text=True).stdout.strip()
    git("init", "-q", "-b", "main")
    for n in range(13):
        (repo / "bridge-rs" / "main.rs").write_text(f"v{n}")
        git("add", ".")
        git("commit", "-qm", f"v{n}")
    first = git("rev-list", "--max-parents=0", "HEAD")
    old = rustbridge.key_at(repo, first)

    def opener(url):
        if url.endswith(f"bridge-{old}/SHA256SUMS"):
            return sums(LINUX, MAC)
        if url.endswith("/SHA256SUMS"):
            return sums(LINUX)
        raise OSError("404")
    on(monkeypatch, MAC)
    assert rustbridge.newest_released(repo, opener) == first


def test_a_new_mac_install_takes_the_version_whose_mac_build_is_out(tmp_path, monkeypatch):
    from bipinstall import checkout
    repo, (v1, v2, v3), git = history(tmp_path)
    old, new = rustbridge.key_at(repo, v1), rustbridge.key_at(repo, v3)

    def opener(url):   # the one before in the old form, the newest with Linux only
        if url.endswith(f"bridge-{old}/SHA256SUMS"):
            return sums(LINUX, MAC)
        if url.endswith(f"bridge-{new}/SHA256SUMS"):
            return sums(LINUX)
        raise OSError("404")
    monkeypatch.delenv(rustbridge.BUILD, raising=False)
    monkeypatch.setattr(checkout, "is_install_clone", lambda repo: True)
    on(monkeypatch, LINUX)
    assert rustbridge.newest_released(repo, opener) == v3 and rustbridge.pick_released(repo, opener) == ""
    on(monkeypatch, MAC)
    assert rustbridge.newest_released(repo, opener) == v1
    assert "installing the one before" in rustbridge.pick_released(repo, opener)
    assert git("rev-parse", "HEAD").strip() == v1


def test_an_update_keeps_the_current_bridge_or_waits_for_the_new_one(tmp_path, monkeypatch):
    monkeypatch.setattr(rustbridge, "key", lambda repo=None: "new000000000")
    rewritten = []
    monkeypatch.setattr(rustbridge, "rewrite_service", lambda home, run: rewritten.append(run))
    attempts = []

    def not_out(home, repo=None, runner=None):
        attempts.append(1)
        raise rustbridge.RustBridgeError("the bridge of this version isn't out yet (HTTPError); try again later")
    monkeypatch.setattr(rustbridge, "ensure", not_out)
    said = rustbridge.keep_in_step(tmp_path, tmp_path)
    assert "the previous bridge keeps running" in said and not rewritten and len(attempts) == 1
    # unattended: waited for, then put in place
    slept = []

    def out_at_third(home, repo=None, runner=None):
        attempts.append(1)
        if len(attempts) < 4:
            raise rustbridge.RustBridgeError("the bridge of this version isn't out yet (HTTPError)")
        return rustbridge.binary(home, "new000000000")
    monkeypatch.setattr(rustbridge, "ensure", out_at_third)
    said = rustbridge.keep_in_step(tmp_path, tmp_path, wait=300, sleep=slept.append)
    assert said == "Bridge new000000000 in place." and slept == [30, 30]
    assert rewritten == [[str(rustbridge.binary(tmp_path, "new000000000")), "serve"]]


def test_a_server_of_the_offer_waits_for_its_bridge_before_moving_back(tmp_path, monkeypatch):
    """2026-10-30: a server bootstrapped 4 min after a public push, 25 min before the workflow published its bridge.
    Moving back would give the place another version than the shared Hermes root made from the same push."""
    from bipinstall import checkout
    repo, (v1, v2, v3), git = history(tmp_path)
    keys = {c: rustbridge.key_at(repo, c) for c in (v1, v2, v3)}
    monkeypatch.delenv(rustbridge.BUILD, raising=False)
    monkeypatch.setattr(rustbridge, "asset", lambda: "bipbridge-linux-x86_64.tar.gz")
    monkeypatch.setattr(checkout, "is_install_clone", lambda repo: True)
    now = [0.0]

    def sleep(seconds):
        now[0] += seconds

    def opener(url):
        if f"bridge-{keys[v1]}/" in url or (f"bridge-{keys[v3]}/" in url and now[0] >= 25 * 60):
            return b""
        raise OSError("404")
    said = rustbridge.pick_released(repo, opener, wait=35, sleep=sleep, clock=lambda: now[0])
    assert "is out" in said and now[0] == 25 * 60 and git("rev-parse", "HEAD").strip() == v3
    # never out within the wait: moved back as before
    now[0] = 0.0

    def only_v1(url):
        if f"bridge-{keys[v1]}/" in url:
            return b""
        raise OSError("404")
    said = rustbridge.pick_released(repo, only_v1, wait=35, sleep=sleep, clock=lambda: now[0])
    assert "installing the one before" in said and git("rev-parse", "HEAD").strip() == v1
    assert now[0] == 35 * 60


def test_a_machine_without_our_builds_is_told_how_to_build_with_little_memory():
    """3/12: the release build peaks near 10 GB in one rustc (-j 1 doesn't lower it, LTO off does): the advice a person
    building it on an 8 GB server gets."""
    said = rustbridge.unsupported("Linux", "riscv64")
    assert "Linux riscv64" in said and "cargo build --release" in said
    assert "CARGO_PROFILE_RELEASE_LTO=false" in said and "swap" in said
    assert "`-j 1` does not lower it" in said
