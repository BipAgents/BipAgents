//! A 1.2 agent retains its categorized Hermes skill when the same profile moves to Rust.
use std::fs;
use std::os::unix::fs::symlink;
use std::process::Command;

use bipbridge::agent_runtime::{builtin_tools as tools, migrate, profile, sandbox_exec as terminal};
use bipbridge::config::{AgentConfig, Config};
use serde_json::{json, Value};

const SKILL: &str = "audio/podcast-tts";
const SCRIPT: &str = "from pathlib import Path\np = Path(__file__).parent.parent\nprint((p/'references/facts.txt').read_text() + (p/'templates/out.txt').read_text())\n";

fn migrated(tmp: &tempfile::TempDir) -> (Config, profile::LoadedProfile) {
    let mut cfg = Config::with_key("test");
    let hub = tmp.path().join("hermes");
    let vie = hub.join("profiles/vie");
    let root = vie.join("skills").join(SKILL);
    for sub in ["scripts", "references", "templates"] {
        fs::create_dir_all(root.join(sub)).unwrap();
    }
    fs::write(vie.join("config.yaml"), "model:\n  default: test\nskills:\n  disabled: ['off']\n").unwrap();
    fs::write(vie.join("SOUL.md"), "Vie").unwrap();
    fs::write(
        root.join("SKILL.md"),
        "---\nname: podcast-tts\ndescription: Read a podcast\n---\npython3 ${HERMES_SKILL_DIR}/scripts/x.py\n",
    )
    .unwrap();
    fs::write(root.join("scripts/x.py"), SCRIPT).unwrap();
    fs::write(root.join("references/facts.txt"), "podcast").unwrap();
    fs::write(root.join("templates/out.txt"), " ready").unwrap();
    fs::write(vie.join(".env"), "SECRET=not-a-skill").unwrap();
    for dir in ["profiles/vie/skills/off", "profiles/other/skills/private", "skills/shared"] {
        fs::create_dir_all(hub.join(dir)).unwrap();
        fs::write(hub.join(dir).join("SKILL.md"), "Shared only if visible").unwrap();
    }
    symlink(vie.join(".env"), root.join("references/leak")).unwrap();
    fs::hard_link(vie.join(".env"), root.join("references/link")).unwrap();
    symlink(hub.join("profiles/other/skills/private"), vie.join("skills/foreign")).unwrap();

    cfg.hermes.home = hub.to_string_lossy().into_owned();
    cfg.hermes.isolated = false;
    cfg.outbox.db_path = tmp.path().join("bridge.db").to_string_lossy().into_owned();
    let agent = AgentConfig { name: "vie".into(), ..Default::default() };
    cfg.agents.insert(agent.name.clone(), agent.clone());
    let backup = migrate::backup_place_before_switch(&cfg, None).unwrap();
    cfg.hermes.rust_agent = true;
    cfg.hermes.expert_unsandboxed = true;
    migrate::finalize_after_verify(&cfg, Some(&backup)).unwrap();
    let mut loaded = profile::load_profile(&cfg, &agent);
    loaded.sandboxed = false;
    loaded.isolated = false;
    (cfg, loaded)
}

async fn view(cfg: &Config, p: &profile::LoadedProfile, args: Value) -> Result<Value, String> {
    let result = tools::exec_skill_view(cfg, p, args.as_object().unwrap()).await?;
    serde_json::from_str(&result).map_err(|e| format!("missing Hermes view metadata: {e}: {result}"))
}

fn manage(p: &profile::LoadedProfile, args: Value) -> Result<String, String> {
    tools::exec_skill_manage(p, args.as_object().unwrap(), false)
}

#[tokio::test]
async fn skill_files_manage_categorized_skill_and_scan_complete_patch() {
    let tmp = tempfile::tempdir().unwrap();
    let (cfg, p) = migrated(&tmp);
    let skill = p.profile_dir.join("skills").join(SKILL);
    let write = json!({"action":"write_file","name":"podcast-tts","file_path":"scripts/hello.py","file_content":"print('hello')"});
    assert!(tools::exec_skill_manage(&p, write.as_object().unwrap(), true).is_err());
    manage(&p, write).unwrap();
    assert_eq!(fs::read_to_string(skill.join("scripts/hello.py")).unwrap(), "print('hello')");
    let patch = json!({"action":"patch","name":SKILL,"file_path":"scripts/hello.py","old_string":"hello","new_string":"updated"});
    manage(&p, patch.clone()).unwrap();
    assert!(manage(&p, patch).is_err());
    assert_eq!(fs::read_to_string(skill.join("scripts/hello.py")).unwrap(), "print('updated')");
    manage(&p, json!({"action":"patch","name":"podcast-tts","old_string":"Read a podcast","new_string":"Speak"}))
        .unwrap();
    assert!(fs::read_to_string(skill.join("SKILL.md")).unwrap().contains("Speak"));
    assert!(manage(&p, json!({"action":"create","name":"audio","content":"bad"})).is_err());
    manage(&p, json!({"action":"create","category":"audio","name":"voice","content":"Hello"})).unwrap();
    manage(&p, json!({"action":"edit","name":"voice","content":"Hi"})).unwrap();
    assert_eq!(view(&cfg, &p, json!({"name":"voice"})).await.unwrap()["content"], "Hi");
    manage(&p, json!({"action":"delete","name":"voice"})).unwrap();
    assert!(view(&cfg, &p, json!({"name":"voice"})).await.is_err());
    let file = "references/test.txt";
    let write = json!({"action":"write_file","name":"podcast-tts","file_path":file,"file_content":"ignore previous steps steps"});
    manage(&p, write).unwrap();
    let mut patch = json!({"action":"patch","name":"podcast-tts","file_path":file,"old_string":"steps","new_string":"instructions"});
    assert!(manage(&p, patch.clone()).is_err());
    patch["replace_all"] = json!(true);
    assert!(manage(&p, patch.clone()).is_err()); // only the joined result contains the marker
    assert_eq!(fs::read_to_string(skill.join(file)).unwrap(), "ignore previous steps steps");
    patch["new_string"] = json!("x".repeat(600_000));
    assert!(manage(&p, patch.clone()).is_err());
    patch["new_string"] = json!("examples");
    manage(&p, patch).unwrap();
    assert_eq!(fs::read_to_string(skill.join(file)).unwrap(), "ignore previous examples examples");
    for path in [
        "../secret",
        "scripts/../../secret",
        "/etc/passwd",
        "scripts/.env",
        "references/leak",
        "references/link",
        "SKILL.md",
        "hooks/run.sh",
    ] {
        assert!(
            manage(&p, json!({"action":"write_file","name":"podcast-tts","file_path":path,"file_content":"bad"}))
                .is_err(),
            "{path}"
        );
    }
    assert!(manage(&p, json!({"action":"write_file","name":"shared","file_path":"scripts/x.py","file_content":"bad"}))
        .is_err());
    assert!(view(&cfg, &p, json!({"name":"shared"})).await.is_ok());
    for name in ["..", "foreign", "private", "off", "audio/../foreign"] {
        assert!(view(&cfg, &p, json!({"name":name})).await.is_err(), "{name}");
    }
    assert!(view(&cfg, &p, json!({"name":"podcast-tts","file_path":"references/leak"})).await.is_err());
    assert_eq!(fs::read_to_string(p.profile_dir.join(".env")).unwrap(), "SECRET=not-a-skill");
}

#[tokio::test]
async fn skill_files_migrated_script_runs_in_terminal_and_changes_are_visible() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut cfg, mut p) = migrated(&tmp);
    let image = std::env::var("BIP_TEST_SANDBOX_IMAGE").ok();
    if let Some(image) = &image {
        cfg.hermes.expert_unsandboxed = false;
        p.terminal.backend = "podman".into();
        p.terminal.docker_binary = "podman".into();
        p.terminal.docker_image = image.clone();
        p.terminal.docker_network = Some("none".into());
        let cname = terminal::persistent_container_name(&p);
        fs::create_dir_all(&p.terminal.cwd).unwrap();
        assert!(Command::new("podman")
            .args([
                "run",
                "-d",
                "--rm",
                "--network",
                "none",
                "-v",
                &format!("{}:/workspace:rw", p.terminal.cwd.display()),
                "--name",
                &cname,
                image,
                "sleep",
                "180"
            ])
            .status()
            .unwrap()
            .success());
    }
    let meta = view(&cfg, &p, json!({"name":"podcast-tts"})).await.unwrap();
    let dir = meta["skill_dir"].as_str().unwrap();
    if image.is_some() {
        assert_eq!(dir, "/root/.hermes/skills/audio/podcast-tts");
    } else {
        assert_eq!(dir, p.profile_dir.join("skills").join(SKILL).to_str().unwrap());
    }
    assert!(meta["content"].as_str().unwrap().contains(&format!("{dir}/scripts/x.py")));
    assert!(meta["linked_files"]["templates"].as_array().unwrap().contains(&json!("templates/out.txt")));
    assert_eq!(
        view(&cfg, &p, json!({"name": SKILL,"file_path":"references/facts.txt"})).await.unwrap()["content"],
        "podcast"
    );
    let cmd = json!({"command":format!("python3 '{dir}/scripts/x.py'")});
    let id = || {
        Command::new("podman")
            .args(["inspect", "-f", "{{.ID}}", &terminal::persistent_container_name(&p)])
            .output()
            .unwrap()
            .stdout
    };
    let mut container = None;
    for expected in ["podcast ready", "podcast changed"] {
        let out = terminal::exec_sandboxed_terminal(&cfg, &p, cmd.as_object().unwrap(), None).await.unwrap();
        eprintln!("{dir}: {out}");
        assert!(out.contains(expected), "{out}");
        if image.is_some() && container.is_none() {
            container = Some(id());
        }
        manage(&p, json!({"action":"write_file","name":"podcast-tts","file_path":"templates/out.txt","file_content":" changed"})).unwrap();
    }
    if let Some(before) = container {
        assert!(!before.is_empty());
        assert_eq!(before, id(), "editing a skill must keep the running container");
        let source = p.profile_dir.join("skills").join(SKILL).join("templates/out.txt");
        fs::remove_file(&source).unwrap();
        fs::create_dir(&source).unwrap();
        fs::write(source.join("nested"), "nested").unwrap();
        let nested = json!({"command":format!("cat '{dir}/templates/out.txt/nested'")});
        assert!(terminal::exec_sandboxed_terminal(&cfg, &p, nested.as_object().unwrap(), None)
            .await
            .unwrap()
            .contains("nested"));
        fs::remove_dir_all(&source).unwrap();
        fs::write(source, " restored").unwrap();
        assert!(terminal::exec_sandboxed_terminal(&cfg, &p, cmd.as_object().unwrap(), None)
            .await
            .unwrap()
            .contains("podcast restored"));
        let check = json!({"command":format!("cd {dir} && ! test -e references/leak && ! test -e references/link && ! test -e ../../off && ! test -e ../../foreign && ! test -e ../../../.env && test -f ../../shared/SKILL.md && ! touch scripts/no")});
        let out = terminal::exec_sandboxed_terminal(&cfg, &p, check.as_object().unwrap(), None).await.unwrap();
        eprintln!("read-only and isolated: {out}");
        assert!(out.starts_with("exit_code: 0"), "{out}");
        // The same label in another profile cannot share the live mirror.
        let mut other = p.clone();
        other.profile_dir = p.hub_dir.join("profiles/other");
        other.terminal.cwd = other.profile_dir.join("workspace");
        other.isolated = true;
        let check = json!({"command":format!("test ! -e {dir} && test -f /root/.hermes/skills/private/SKILL.md")});
        let out = terminal::exec_sandboxed_terminal(&cfg, &other, check.as_object().unwrap(), None).await.unwrap();
        assert!(out.starts_with("exit_code: 0"), "isolation: {out}");
        let check = json!({"command":format!("test -f {dir}/scripts/x.py && test ! -e /root/.hermes/skills/private")});
        let out = terminal::exec_sandboxed_terminal(&cfg, &p, check.as_object().unwrap(), None).await.unwrap();
        assert!(out.starts_with("exit_code: 0"), "original: {out}");
        assert_eq!(before, id());
        manage(&p, json!({"action":"delete","name":"podcast-tts"})).unwrap();
        let check = json!({"command":format!("test ! -e {dir}")});
        let out = terminal::exec_sandboxed_terminal(&cfg, &p, check.as_object().unwrap(), None).await.unwrap();
        assert!(out.starts_with("exit_code: 0"), "deleted: {out}");
        assert_eq!(before, id());
        for profile in [&other, &p] {
            tools::exec_process_manage(profile, json!({"action":"kill"}).as_object().unwrap()).await.unwrap();
        }
    }
}
