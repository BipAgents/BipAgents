"""What runs on a place never names a file the public repository doesn't have.

A place installs and updates from the public repository, the export of scripts/public-paths.txt minus
scripts/public-exclude.txt (scripts/publish-public.sh). 17/12: the installer read VERSION, which is not exported; the
private tree has it, so every test and the battery passed, and on the 1.3 pre-test every new place stopped at step 5
(« Cannot check the version of this install »). This reads the exported code that runs on a place (the installer,
install.sh, the cloud setup, the units, the browser and sandbox images, Pocket, the voices, the bridge's Python assets)
and fails on a path it names that a place's checkout lacks: only the private tree has it, or install.sh's sparse
checkout leaves it out (checkout.BASE: App/, android/, site/, the recordings). That is a root file (VERSION,
CHANGES.md…), a path with a folder (« scripts/x.py ») or a folder joined to the repository's root (REPO / "scripts").

The release battery's installer-ext4 suite also runs the installer's tests in the exported tree itself
(scripts/public_tree.py). Here the private tree only: scripts/ is not exported, nor are the lists.
"""
from __future__ import annotations

import ast
import fnmatch
import importlib.util
import re
import subprocess
from pathlib import Path

import pytest

from bipinstall import checkout

ROOT = Path(__file__).resolve().parents[2]
HELPER = ROOT / "scripts" / "public_tree.py"
pytestmark = pytest.mark.skipif(not HELPER.exists(), reason="scripts/ is private: this tree is the export itself")

# what runs on a place (site/ and docs/ are built and published from the private repository; tests are not run there)
RUNTIME = ("install.sh", "install.ps1", "installer/", "bridge/systemd/", "bridge/launchd/", "bridge-rs/assets/",
           "browser/", "sandbox/", "pocket/", "voices/", "tts/", "hermes/", "relay/")
# (.json: data, whose mentions of scripts/ say what generated them)
NOT_RUNTIME = re.compile(r"(^|/)(tests?|tests_[a-z]+)/|(^|/)(test_[^/]*|conftest)\.py$|\.(md|rs|json|png|jpg|svg|wav"
                         r"|onnx|safetensors|bin|patch|lock)$")
# exported tools that never run on a place, each with where it runs instead
NOT_ON_A_PLACE = {
    "voices/onnx/store_packs.py": "the stores' voice packs, made on the Mac into android/voicepacks/ (gitignored)",
}
# the names a module gives the repository's root (REPO / "x" is a path of the repository, not of a home)
REPO_NAMES = {"REPO", "ROOT", "REPO_ROOT", "_REPO", "repo"}
TOKEN = re.compile(r"[A-Za-z0-9_.\-/${}]+")


def helper():
    spec = importlib.util.spec_from_file_location("public_tree", HELPER)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def tracked() -> list[str]:
    done = subprocess.run(["git", "-C", str(ROOT), "ls-files"], capture_output=True, text=True)
    if done.returncode:
        pytest.skip("not a git checkout")
    return done.stdout.split()


class Export:
    def __init__(self):
        self.p = helper()
        self.keep, self.drop = self.p.lists(ROOT)
        self.files = tracked()
        public, private = set(), set()
        for f in self.files:
            parts = f.split("/")
            into = public if self.on_place(f) else private
            into.update("/".join(parts[:i]) for i in range(1, len(parts) + 1))
        # a path the private tree has and a place has nothing at (a folder partly there is not one)
        self.private_only = private - public
        self.root_files = {f for f in self.files if "/" not in f}

    def on_place(self, path: str) -> bool:
        """In the public repository and in a place's sparse checkout (install.sh, checkout.BASE)."""
        if not self.p.exported(path, self.keep, self.drop):
            return False
        for rule in checkout.BASE:
            if not rule.startswith("!/"):
                continue
            left_out = rule[2:]
            folder = left_out.endswith("/")
            if path.startswith(left_out) if folder else fnmatch.fnmatch(path, left_out.replace("**/", "*")):
                return False
        return True

    def missing(self, text: str, joined_to_repo: bool = False) -> str | None:
        """`text` as a path of the repository that the export lacks, else None."""
        path = text.strip().removeprefix("./").strip("/")
        path = re.sub(r"^(\$\{?[A-Za-z_]+\}?|\.\.)/", "", path)   # "$here/VERSION", "../scripts/x"
        if not path or path not in self.private_only:
            return None
        if joined_to_repo or "/" in path or path in self.root_files:
            return path
        return None   # a bare word that is also a private folder's name (« scripts », « internal »): not a path

    def runtime_files(self) -> list[str]:
        return [f for f in self.files if self.p.exported(f, self.keep, self.drop)
                and f.startswith(RUNTIME) and not NOT_RUNTIME.search(f) and f not in NOT_ON_A_PLACE]


def repo_chain(node: ast.AST) -> str | None:
    """REPO / "a" / "b" → "a/b" (the string parts after a name of the repository's root), else None."""
    parts = []
    while isinstance(node, ast.BinOp) and isinstance(node.op, ast.Div):
        if not (isinstance(node.right, ast.Constant) and isinstance(node.right.value, str)):
            return None
        parts.insert(0, node.right.value)
        node = node.left
    base = node.id if isinstance(node, ast.Name) else node.attr if isinstance(node, ast.Attribute) else None
    return "/".join(p.strip("/") for p in parts) if parts and base in REPO_NAMES else None


def python_findings(export: Export, name: str, source: str) -> list[str]:
    found = []
    tree = ast.parse(source, name)
    # REPO / "a" / "b" once, whole: not again as its inner REPO / "a"
    inner = {id(n.left) for n in ast.walk(tree) if isinstance(n, ast.BinOp) and isinstance(n.op, ast.Div)}
    for node in ast.walk(tree):
        if isinstance(node, ast.BinOp) and id(node) not in inner:
            chain = repo_chain(node)
            if chain and export.missing(chain, joined_to_repo=True):
                found.append(f"{name}:{node.lineno}: {chain}")
        elif isinstance(node, ast.Constant) and isinstance(node.value, str) and "\n" not in node.value:
            path = export.missing(node.value)
            if path:
                found.append(f"{name}:{node.lineno}: {path}")
    return sorted(set(found))


def text_findings(export: Export, name: str, source: str) -> list[str]:
    found = []
    for number, line in enumerate(source.splitlines(), 1):
        code = line.split("#", 1)[0] if not line.lstrip().startswith("#") else ""
        for token in TOKEN.findall(code):
            path = export.missing(token)
            if path:
                found.append(f"{name}:{number}: {path}")
    return found


@pytest.fixture(scope="module")
def export():
    return Export()


def test_a_place_lacks_the_apps_and_recordings_but_has_its_voices(export):
    assert not export.on_place("App/Resources/Demo/agent-catalogue-demo.json") and not export.on_place("site/build.py")
    assert export.on_place("voices/onnx/reference.py") and export.on_place("installer/bipinstall/conversations.py")
    wav = next(f for f in export.files if f.startswith("voices/") and f.endswith(".wav"))
    assert not export.on_place(wav)


def test_version_is_not_exported(export):
    # the case of 17/12: if VERSION is ever exported, this file's premise changed (check scripts/app-version)
    assert "VERSION" in export.private_only


def test_runtime_code_names_no_private_file(export):
    files = export.runtime_files()
    assert set(NOT_ON_A_PLACE) <= set(export.files), "NOT_ON_A_PLACE names a file gone: take it out"
    assert "installer/bipinstall/conversations.py" in files and "install.sh" in files
    found = []
    for name in files:
        try:
            source = (ROOT / name).read_text(encoding="utf-8")
        except (UnicodeDecodeError, OSError):
            continue
        found += python_findings(export, name, source) if name.endswith(".py") else text_findings(export, name, source)
    assert found == [], ("a place installs from the public repository, which lacks these "
                         "(scripts/public-paths.txt):\n" + "\n".join(found))


@pytest.mark.parametrize("source,hit", [
    ('version = (migrations.REPO / "VERSION").read_text()', "VERSION"),   # 17/12
    ('ver_file = REPO / "VERSION"', "VERSION"),
    ('p = REPO / "scripts" / "app-version"', "scripts/app-version"),
    ('p = repo / "scripts"', "scripts"),
    ('p = Path(here, "scripts/app-version")', "scripts/app-version"),
    ('p = f"{REPO}/VERSION"', "VERSION"),
    ('p = home / "scripts"', None),            # a Hermes profile's own folder
    ('names = ("hooks", "scripts")', None),
    ('suffixes = ("local", "internal")', None),
    ('p = REPO / "installer" / "bipinstall"', None),
    # exported, but not in a place's checkout
    ('p = REPO / "App" / "Resources" / "Demo" / "agent-catalogue-demo.json"',
     "App/Resources/Demo/agent-catalogue-demo.json"),
])
def test_the_check_sees_a_private_path(export, source, hit):
    found = python_findings(export, "x.py", source)
    assert found == ([f"x.py:1: {hit}"] if hit else [])


def test_the_check_reads_shell_and_units(export):
    assert text_findings(export, "x.sh", 'v=$(cat "$here/VERSION")\n# scripts/app-version in a comment\n') == \
        ["x.sh:1: VERSION"]
    assert text_findings(export, "x.service", "ExecStart=/usr/bin/python3 installer/run.py\n") == []
