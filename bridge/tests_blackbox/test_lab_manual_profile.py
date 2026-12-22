"""Linux only. Crash on the first private send, without switching generations."""
import importlib.util
import threading
from pathlib import Path

import pytest

from bbkit.common import AUTH
from bbkit.lab_migration import copy_db
from bbkit.servers import wait_until
from conftest import managed_install, profile, wait_registered
from test_lab_dispatch import crash, stored, streams
from test_rust_agent_122_parity import MockOpenAI
from test_threads_send import send

REPO = Path(__file__).resolve().parents[2]
SQL = REPO / "bridge-rs/src/threads/lab.sql"
# scripts/ stays private (scripts/public-paths.txt): the public repository has no laboratory migration
LAB = REPO / "scripts/refonte-lab/migration.py"
needs_lab = pytest.mark.skipif(not LAB.is_file(), reason="scripts/refonte-lab/ is private, not in this export")


@needs_lab
@pytest.mark.parametrize("cut", ["reserved", "started"])
def test_manual_profile_first_send_interrupted(bridges, fakes, monkeypatch, tmp_path, cut):
    spec = importlib.util.spec_from_file_location("migration", LAB)
    lab = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(lab)
    monkeypatch.setenv("BIPAGENTS_LAB_REFONTE", "1")
    entered, release = threading.Event(), threading.Event()

    def answer(body):
        if body.get("stream"):
            entered.set()
            assert release.wait(45)
        return {"content": "Bonjour Lilas"}

    model = MockOpenAI(answer).start()
    try:
        b = bridges.new()
        b.config.update(agents={}, cloud=True, place={"agents_max": 4})
        hub = "http://127.0.0.1:1"
        home = managed_install(b, fakes, agents=("bip",), rust_agent=True, hub_url=hub, public_hub_url=hub)
        b.config["agents"]["bip"]["hermes_url"] = hub + "/p/bip"
        for folder in (home, profile(home, "bip")):
            (folder / "config.yaml").write_text(
                f"model:\n  provider: custom\n  default: test-model\n  base_url: {model.url}\n"
                "  key_env: CUSTOM_MODEL_API_KEY\n  supports_vision: true\nplatform_toolsets:\n  api_server: [clarify]\n")
            (folder / ".env").write_text("CUSTOM_MODEL_API_KEY=synthetic-key\nAPI_SERVER_KEY=old-key\n")
        b.start()
        wait_registered(b, ["bip"])
        assert b.get("/v1/threads/main", headers=AUTH, params={"agent": "bip"}).status_code == 200
        b.stop()
        root = tmp_path / "pilot"
        source = root / "source"
        source.mkdir(parents=True)
        primary = home / "profiles/bip/state.db"
        native = home / "profiles/lilas/state.db"
        assert not native.parent.exists()
        copy_db(b.db_path, source / "bridge.db")
        copy_db(primary, source / "state.db")
        (root / "current").symlink_to("source")
        before = lab.fingerprint(source)
        (root / ".synthetic").write_text(before)
        lab.migrate(root, "prepare", SQL)
        selected = lab.migrate(root, "activate")
        copy_db(selected / "bridge.db", b.db_path)
        copy_db(selected / "state.db", primary)
        b.env_extra["BIPAGENTS_LAB_REFONTE"] = "1"
        b.start(write=False)
        form = dict(name="Lilas", lang="fr", client_id="create-lilas", group="Atelier",
                    custom=dict(category="creative", role="Mon atelier de gravure"),
                    initial_settings=dict(category="creative", color="#12ab34"))
        created = b.post("/v1/agents", headers=AUTH, json=form)
        assert created.status_code == 201, created.text
        made = created.json()
        assert made["id"] == "lilas" and made["url"] and made["group"] == "Atelier"
        assert made["initial_settings_state"] == "applied"
        assert made["category"] == "creative" and made["color"] == "#12AB34"
        with lab.database(native) as db, lab.database(b.db_path) as bridge:
            assert db.execute(lab.PHASE).fetchone() == bridge.execute(lab.PHASE).fetchone() == ("active", 1, 1)
            origin, = db.execute("SELECT agent,origin,born FROM lab_profile_origin").fetchall()
            assert origin[0] == "lilas" and origin[2] == 1
            assert bridge.execute("SELECT * FROM lab_native_profiles").fetchall() == [origin]
            (session,), = db.execute("SELECT id FROM sessions WHERE title='Bot Chat' AND archived=0").fetchall()
            assert not db.execute("SELECT 1 FROM messages").fetchone()
            lab.check_native(db, 1)

        def get(path):
            result = b.get("/v1/" + path, headers=AUTH, params={"agent": "lilas"} if path.startswith("threads/") else {})
            assert result.status_code == 200, result.text
            return result.json()

        def requested():
            agents = get("agents")["agents"]
            assert sorted(a["id"] for a in agents) == ["bip", "lilas"]
            return next(a["requested"] for a in agents if a["id"] == "lilas")

        def rights():
            return {t["name"]: t["enabled"] for t in get("agents/lilas/settings")["toolsets"]}

        stamp = requested()
        assert stamp and get("guide")["welcome"]["lilas"]["session"] is None
        assert rights()["vision"] and rights()["web"]
        # A second device revokes a recommended right before the original form is replayed.
        change = b.patch("/v1/agents/lilas/settings", headers=AUTH, json={"toolsets": {"vision": False}})
        assert change.status_code == 200, change.text
        kept = rights()
        assert not kept["vision"] and not kept["terminal"]
        thread = get("threads/main")["id"]
        client = "first-lilas"
        path = f"threads/{thread}/sends/{client}"

        def attempt():
            return send(b, thread, client, "Bonjour", agent="lilas")

        if cut == "reserved":
            with lab.database(b.db_path) as bridge:
                bridge.execute("""CREATE TRIGGER pause_lilas AFTER UPDATE OF phase ON lab_dispatch
                    WHEN NEW.agent='lilas' AND NEW.phase='reserved'
                    BEGIN UPDATE lab_migration SET phase='maintenance'; END""")
        sent = attempt()
        assert sent.status_code in ((200, 423) if cut == "reserved" else (200,)), sent.text
        if cut == "started":
            assert entered.wait(15) and sent.json()["state"] == "started"
        phase, run, message, seq = stored(b, client)
        assert phase == cut and run and message and seq
        assert len(streams(model)) == int(cut == "started")
        crash(b)
        if cut == "reserved":
            # Same files, same generation. Offline repair rejects a pending native reservation.
            b.start(write=False)
            assert get(path)["state"] == "read_only"
            with lab.database(native) as db:
                version = db.execute("PRAGMA data_version").fetchone()
                assert attempt().status_code == 423
                assert db.execute("PRAGMA data_version").fetchone() == version
                assert not db.execute("SELECT 1 FROM messages").fetchone()
            assert stored(b, client) == (phase, run, message, seq) and not streams(model)
            b.stop()
            with lab.database(b.db_path) as bridge:
                bridge.execute("DROP TRIGGER pause_lilas")
                bridge.execute("UPDATE lab_migration SET phase='active'")
        else:
            release.set()
        b.start(write=False)
        if cut == "reserved":
            assert entered.wait(20), b.log_tail()
            release.set()
            assert wait_until(lambda: get(path)["dispatch_state"] == "completed", timeout=20)
        expected = "completed" if cut == "reserved" else "needs_review"
        status = get(path)
        # GET can return the app's richer "reply" view. The durable state
        # and ids are shared with the POST receipt in either representation.
        assert status["dispatch_state"] == expected and status["next"] is None
        assert status["state"] in (("completed", "reply") if cut == "reserved" else ("needs_review",))
        assert (status["run_id"], status["message_id"]) == (run, message)
        assert bool(status["reply_id"]) == (cut == "reserved")
        welcome = get("guide")["welcome"]["lilas"]
        assert welcome["session"] == session and "Mon atelier de gravure" in welcome["text"]
        for _ in range(2):
            assert rights() == kept
            assert b.post("/v1/agents", headers=AUTH, json=dict(form, group="Other")).status_code == 409
            again = b.post("/v1/agents", headers=AUTH, json=form)
            assert again.status_code == 201 and again.json() == made
            assert requested() == stamp and get("guide")["welcome"]["lilas"] == welcome
            assert rights() == kept
            retry = attempt()
            assert retry.status_code == 200, retry.text
            receipt = retry.json()
            assert receipt["state"] == ("known" if cut == "reserved" else "needs_review")
            assert receipt["tip"] == session and receipt["client_id"] == client
            for key in ("run_id", "message_id", "reply_id", "dispatch_state", "thread"):
                assert receipt[key] == status[key]
            assert send(b, thread, client, "Autre", agent="lilas").status_code == 409
            assert stored(b, client) == ("started", run, message, seq)
            assert len(streams(model)) == 1
            b.restart(write=False)
        b.stop()
        assert len(streams(model)) == 1
        with lab.database(native) as db, lab.database(b.db_path) as bridge:
            assert bridge.execute("SELECT * FROM lab_native_profiles").fetchall() == [origin]
            assert db.execute("SELECT agent,origin,born FROM lab_profile_origin").fetchall() == [origin]
            assert db.execute("SELECT id FROM sessions WHERE title='Bot Chat'").fetchall() == [(session,)]
            users = db.execute("SELECT 'm_'||message_uid FROM messages WHERE role='user'").fetchall()
            assert users == [(message,)] if cut == "reserved" else users in ([], [(message,)])
            replies = db.execute("SELECT 'm_'||message_uid,content FROM messages WHERE role='assistant'").fetchall()
            if cut == "reserved":
                assert [r[0] for r in replies] == [status["reply_id"]]
            else:  # never replayed: one line says it was cut (1.3.1), whatever the number of restarts
                assert [r[1] for r in replies] == ["J’ai été interrompu. Renvoie ton message."]
        assert lab.fingerprint(source) == before
    finally:
        release.set()
        model.stop()
