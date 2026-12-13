"""Linux only. Run explicitly with the pinned synthetic.tgz and the integrated Rust bridge."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import sys
import tarfile

import pytest

from bbkit.common import AUTH
from bbkit.lab_migration import copy_db
from conftest import managed_install, profile

REPO = Path(__file__).resolve().parents[2]
SQL = REPO / "bridge-rs/src/threads/lab.sql"
ARCHIVE = "d7cd473c2dda18b8f30e226648ca8c54805f98f3c0c8791a7cc2704d9194e582"


def active_copy(tmp_path, version):
    archive = Path(os.environ["REFONTE_SYNTHETIC"])
    assert hashlib.sha256(archive.read_bytes()).hexdigest() == ARCHIVE
    with tarfile.open(archive) as tar:
        tar.extractall(tmp_path, members=[m for m in tar if not Path(m.name).name.startswith("._")], filter="data")
    root = tmp_path / f"source{version}"
    spec = importlib.util.spec_from_file_location("migration", REPO / "scripts/refonte-lab/migration.py")
    lab = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(lab)
    before = lab.fingerprint(root / "source")
    lab.migrate(root, "prepare", SQL)
    selected = lab.migrate(root, "activate")
    with lab.database(selected / "state.db") as db:
        assert lab.schema(db) == {1: 33, 6: 34}[version]
    return lab, selected, before


@pytest.mark.skipif(sys.platform != "linux" or "REFONTE_SYNTHETIC" not in os.environ,
                    reason="explicit Linux synthetic profile run")
@pytest.mark.parametrize("version", [1, 6])
@pytest.mark.parametrize("layout", ["alias", "space"])
def test_profile_paths(bridges, fakes, monkeypatch, tmp_path, version, layout):
    monkeypatch.setenv("BIPAGENTS_LAB_REFONTE", "1")
    lab, selected, before = active_copy(tmp_path, version)
    b = bridges.new()
    b.config.update(agents={}, cloud=True, place={"agents_max": 4})
    url = "http://127.0.0.1:1"
    home = managed_install(b, fakes, agents=("Wellness",), rust_agent=True, hub_url=url, public_hub_url=url)
    b.config["agents"]["Wellness"]["hermes_url"] = url + "/p/Wellness"
    b.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"
    alias = tmp_path / "linked"
    alias.symlink_to(b.root)
    if layout == "space":
        # Layout only. The existing test backend requires the explicit FAKE switch.
        control = b.root / "space"
        mount = control / "open"
        mount.mkdir(parents=True)
        (control / "space.json").write_text(json.dumps({"enabled": True, "backend": "fake"}))
        (mount / ".bipagents-space").write_text("open")
        home.rename(mount / "hermes")
        home.symlink_to(mount / "hermes")
        b.env_extra.update(BIPAGENTS_SPACE_DIR=str(control), BIPAGENTS_SPACE_FAKE="1")
        b.config["data_dir"] = str(mount / "data")
    else:
        b.config["hermes"]["home"] = str(alias / home.name)
        b.config["data_dir"] = str(alias / "data")
    b.data.mkdir(exist_ok=True)
    primary = profile(home, "Wellness")
    for folder in (primary, home):
        (folder / "config.yaml").write_text(
            "model:\n  provider: lmstudio\n  default: local\n  supports_vision: true\n"
            "platform_toolsets:\n  api_server: [clarify]\n")
    copy_db(selected / "state.db", primary / "state.db")
    copy_db(selected / "bridge.db", b.db_path)
    native = home / "profiles/lilas/state.db"
    form = dict(name="Lilas", lang="fr", client_id="private-lilas",
                custom=dict(category="creative", role="Mon atelier de gravure"),
                initial_settings=dict(category="creative", color="#12ab34"))
    b.start()
    try:
        made = b.post("/v1/agents", headers=AUTH, json=form)
        assert made.status_code == 201, made.text
        assert made.json()["id"] == "lilas" and made.json()["initial_settings_state"] == "applied"
        guide = b.get("/v1/guide", headers=AUTH).json()["welcome"]["lilas"]
        b.stop()
        b.start(write=False)
        again = b.post("/v1/agents", headers=AUTH, json=form)
        assert again.status_code == 201 and again.json() == made.json(), again.text
        assert b.get("/v1/guide", headers=AUTH).json()["welcome"]["lilas"] == guide
        if layout == "space":
            assert native.resolve().is_relative_to(mount / "hermes")
            assert b.db_path.resolve().is_relative_to(mount / "data")
            assert not (b.root / "data/bridge.db").exists()
            # Simulate the loss of the marker while the process still sees files.
            (mount / ".bipagents-space").unlink()
            other = dict(form, name="Rose", client_id="private-rose")
            denied = b.post("/v1/agents", headers=AUTH, json=other)
            assert denied.status_code == 503, denied.text
            assert not (home / "profiles/rose").exists()
    finally:
        b.stop()
    with lab.database(native) as db, lab.database(b.db_path) as bridge:
        assert db.execute(lab.PHASE).fetchone() == bridge.execute(lab.PHASE).fetchone() == ("active", 1, 1)
        origin, = db.execute("SELECT agent,origin,born FROM lab_profile_origin").fetchall()
        assert origin[0] == "lilas" and origin[2] == 1
        assert bridge.execute("SELECT * FROM lab_native_profiles").fetchall() == [origin]
        assert db.execute("SELECT count(*) FROM sessions WHERE title='Bot Chat'").fetchone() == (1,)
        lab.check_native(db, 1)
    assert lab.fingerprint(selected.parent / "source") == before
