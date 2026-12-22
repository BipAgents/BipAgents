"""The legal texts have one source: the branch the live sites are built from.

    python3 site/legal_source.py                  # checks (site/build.py does it first, and stops when it fails)
    python3 site/legal_source.py --from <commit>  # takes the texts of that commit of the site's branch, and records it

A text is corrected on the site's branch, then taken here with --from: never typed twice. docs/legal/published.json
records the commit and the fingerprint of each text. The check fails when a text here is not the recorded one, when the
record is not that commit's, or when the site's branch, as last fetched, has other texts. What a coming release adds
waits beside, in docs/legal/avec-*.patch.
Standard library only.
"""
from __future__ import annotations

import hashlib
import json
import subprocess
import sys
from pathlib import Path
from typing import Dict, List, Optional

REPO = Path(__file__).resolve().parent.parent
BRANCH = "site-live-1-3"
FOLDER = "docs/legal"
RECORD = f"{FOLDER}/published.json"
TEXTS = [f"{name}.{lang}.md" for name in ("privacy", "offer", "terms", "beta", "acceptable-use")
         for lang in ("fr", "en", "de", "es")] + ["mentions-legales.fr.md"]


def fingerprint(data: Optional[bytes]) -> str:
    return hashlib.sha256(data).hexdigest() if data is not None else "missing"


def git(repo: Path, *args: str) -> Optional[bytes]:
    """The command's output, or None when it fails (no git, no such branch: a public copy, a partial clone)."""
    try:
        done = subprocess.run(["git", "-C", str(repo), *args], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    except OSError:
        return None
    return done.stdout if done.returncode == 0 else None


def texts_at(repo: Path, commit: str) -> Dict[str, str]:
    return {name: fingerprint(git(repo, "show", f"{commit}:{FOLDER}/{name}")) for name in TEXTS}


def differing(one: Dict[str, str], other: Dict[str, str]) -> List[str]:
    return [name for name in TEXTS if one.get(name) != other.get(name)]


def problems(repo: Path = REPO) -> List[str]:
    record = json.loads((repo / RECORD).read_text(encoding="utf-8"))
    here = {name: fingerprint(path.read_bytes() if path.exists() else None)
            for name, path in ((name, repo / FOLDER / name) for name in TEXTS)}
    changed = differing(here, record["texts"])
    if changed:
        return [f"{', '.join(changed)}: not the text recorded from {BRANCH} ({record['commit'][:9]}). Correct it on "
                f"{BRANCH}, then: python3 site/legal_source.py --from <commit>"]
    noted = git(repo, "cat-file", "-e", f"{record['commit']}^{{commit}}") is not None
    by_hand = differing(record["texts"], texts_at(repo, record["commit"])) if noted else []
    if by_hand:
        return [f"{', '.join(by_hand)}: {RECORD} was changed by hand, commit {record['commit'][:9]} has another text. "
                f"Correct it on {BRANCH}, then: python3 site/legal_source.py --from <commit>"]
    head = git(repo, "rev-parse", "--verify", "--quiet", f"refs/remotes/origin/{BRANCH}^{{commit}}")
    if head is None:
        print(f"legal texts: origin/{BRANCH} is not here, compared with the record only")
        return []
    live = head.decode().strip()
    published = texts_at(repo, live)
    other = differing(here, published)
    if not other:
        return []
    # Corrected texts wait for their publication: fine as long as the live ones have not moved since.
    if not noted:
        return [f"the recorded commit {record['commit'][:9]} is not here: git fetch origin, then try again"]
    base = git(repo, "merge-base", live, record["commit"])
    if base is not None and not differing(published, texts_at(repo, base.decode().strip())):
        print(f"legal texts: {len(other)} corrected, waiting on {record['commit'][:9]} to be published")
        return []
    return [f"{', '.join(other)}: the live sites ({BRANCH} {live[:9]}) have another text. Take theirs: "
            f"python3 site/legal_source.py --from origin/{BRANCH}"]


def take(commit: str, repo: Path = REPO) -> None:
    full = git(repo, "rev-parse", "--verify", "--quiet", f"{commit}^{{commit}}")
    if full is None:
        raise SystemExit(f"unknown commit: {commit}")
    sha = full.decode().strip()
    found = {name: git(repo, "show", f"{sha}:{FOLDER}/{name}") for name in TEXTS}
    absent = [name for name, data in found.items() if data is None]
    if absent:
        raise SystemExit(f"{sha[:9]} has no {', '.join(absent)}")
    for name, data in found.items():
        (repo / FOLDER / name).write_bytes(data or b"")
    record = {"branch": BRANCH, "commit": sha, "texts": {name: fingerprint(data) for name, data in found.items()}}
    (repo / RECORD).write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8")
    print(f"legal texts: taken from {sha[:9]}")
    for patch in sorted((repo / FOLDER).glob("avec-*.patch")):
        if git(repo, "apply", "--check", str(patch)) is None:
            print(f"{patch.name} no longer applies to these texts: refresh it")


def check(repo: Path = REPO) -> None:
    found = problems(repo)
    if found:
        raise SystemExit("legal texts: " + "\n".join(found))


if __name__ == "__main__":
    if sys.argv[1:2] == ["--from"] and len(sys.argv) == 3:
        take(sys.argv[2])
    elif len(sys.argv) > 1:
        raise SystemExit(__doc__)
    check()
