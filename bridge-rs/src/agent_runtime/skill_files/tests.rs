use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::process::Command;

use super::*;
use crate::agent_runtime::profile::load_profile;
use crate::config::{AgentConfig, Config};

// Isolate HOME in a child test process, even under a multi-threaded test runner.
fn with_home(expected_skips: &[&str], run: impl FnOnce(&Path, &LoadedProfile)) {
    const CHILD: &str = "BIP_TEST_SKILLS_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let home = tempfile::tempdir().unwrap();
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
            .env(CHILD, "1")
            .env("HOME", home.path().join("home"))
            .output()
            .unwrap();
        let logs = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{logs}");
        assert!(!logs.contains("DO_NOT_LOG"));
        assert!(!logs.contains(home.path().to_string_lossy().as_ref()));
        assert!(String::from_utf8_lossy(&out.stdout).contains("1 passed"), "{logs}");
        for name in expected_skips {
            assert!(logs.lines().any(|s| s.contains("skill directory skipped") && s.contains(name)), "{name}: {logs}");
        }
        return;
    }
    tracing_subscriber::fmt().without_time().with_ansi(false).with_writer(std::io::stderr).init();
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    fs::create_dir(&home).expect("a new, empty HOME for each test");
    let mut cfg = Config::with_key("test");
    cfg.hermes.home = home.join(".hermes").to_string_lossy().into_owned();
    cfg.outbox.db_path = home.join("bridge-data/store.db").to_string_lossy().into_owned();
    let agent = AgentConfig { name: "vie".into(), ..Default::default() };
    let other = AgentConfig {
        name: "custom".into(),
        host_home: Some(home.join("elsewhere").to_string_lossy().into_owned()),
        ..Default::default()
    };
    cfg.agents.insert(other.name.clone(), other);
    let p = load_profile(&cfg, &agent);
    fs::create_dir_all(&p.profile_dir).unwrap();
    run(&home, &p);
}

fn skill(path: &Path) {
    fs::create_dir_all(path.join("scripts")).unwrap();
    fs::write(path.join(GUIDE), "python3 ${HERMES_SKILL_DIR}/scripts/x.py").unwrap();
    fs::write(path.join("scripts/x.py"), "print(42)").unwrap();
}

fn read(p: &LoadedProfile, args: Value) -> Result<Value, String> {
    let output = view(p, args.as_object().unwrap(), Some(SandboxMode::Podman))?;
    Ok(serde_json::from_str(&output).unwrap())
}

fn assert_read_only(p: &LoadedProfile, name: &str) {
    let guide = read(p, json!({"name":name})).unwrap();
    assert_eq!(guide["skill_dir"], format!("{MOUNT}/{name}"));
    assert_eq!(guide["content"], format!("python3 {MOUNT}/{name}/scripts/x.py"));
    let script = read(p, json!({"name":name,"file_path":"scripts/x.py"})).unwrap();
    assert_eq!(script["content"], "print(42)");
    for args in [
        json!({"action":"write_file","name":name,"file_path":"scripts/x.py","file_content":"edited"}),
        json!({"action":"patch","name":name,"old_string":"python3","new_string":"python"}),
        json!({"action":"delete","name":name}),
    ] {
        assert!(manage(p, args.as_object().unwrap(), false).is_err(), "{args}");
    }
    let dir = refresh(p).unwrap().0.join(name);
    assert!(!dir.is_symlink());
    assert_eq!(fs::read_to_string(dir.join("scripts/x.py")).unwrap(), "print(42)");
}

#[test]
fn both_home_and_linked_skill_must_belong_to_the_user() {
    // SAFETY: geteuid has no preconditions and cannot fail.
    let uid = unsafe { libc::geteuid() };
    assert!(owned_by_user(uid, uid));
    assert!(!owned_by_user(uid, uid ^ 1));
    assert!(!owned_by_user(uid ^ 1, uid));
}

#[test]
fn linked_skill_in_profile_and_home_has_a_read_only_copy() {
    with_home(&["scripts/leak", "scripts/hard", "references", "scripts/.env", "scripts/vault"], |home, p| {
        let root = p.profile_dir.join("skills");
        fs::create_dir(&root).unwrap();
        let linked = p.profile_dir.join("skill-src/linked");
        skill(&linked);
        symlink("../skill-src/linked", root.join("linked")).unwrap();
        skill(&home.join("skill-src/shared"));
        fs::create_dir(p.hub_dir.join("skills")).unwrap();
        symlink(home.join("skill-src/shared"), p.hub_dir.join("skills/shared")).unwrap();
        fs::write(home.join(".env"), "DO_NOT_LOG").unwrap();
        fs::write(linked.join("scripts/.env"), "DO_NOT_LOG").unwrap();
        fs::create_dir(home.join("vault")).unwrap();
        fs::write(home.join("vault/key"), "DO_NOT_LOG").unwrap();
        symlink(home.join("vault"), linked.join("references")).unwrap();
        symlink(home.join("vault"), linked.join("scripts/vault")).unwrap();
        symlink(home.join(".env"), linked.join("scripts/leak")).unwrap();
        fs::hard_link(home.join(".env"), linked.join("scripts/hard")).unwrap();
        assert_read_only(p, "linked");
        assert_read_only(p, "shared");
        for file in ["scripts/leak", "scripts/hard", "scripts/.env", "scripts/vault/key", "references/key"] {
            assert!(read(p, json!({"name":"linked","file_path":file})).is_err());
            assert!(!refresh(p).unwrap().0.join("linked").join(file).exists());
        }
        fs::remove_file(root.join("linked")).unwrap();
        symlink("/etc", root.join("linked")).unwrap();
        assert!(!refresh(p).unwrap().0.join("linked").exists());
    });
}

#[test]
fn linked_skills_root_loads_categories_and_cannot_create() {
    with_home(&["skills"], |home, p| {
        let root = p.profile_dir.join("skills");
        skill(&p.profile_dir.join("skills-real/audio/show"));
        symlink("skills-real", &root).unwrap();
        assert_read_only(p, "audio/show");
        let args = json!({"action":"create","name":"new","content":"new"});
        assert!(manage(p, args.as_object().unwrap(), false).is_err());
        assert!(!root.join("new").exists());
        fs::remove_file(&root).unwrap();
        skill(&home.join(".ssh/no"));
        symlink(home.join(".ssh"), &root).unwrap();
        assert!(load_skills(p).is_empty());
        assert!(!refresh(p).unwrap().0.join("audio").exists());
    });
}

#[test]
fn outside_private_foreign_and_cyclic_links_are_logged_and_skipped() {
    with_home(&["outside", "secret0", "cycle", "foreign", "empty"], |home, p| {
        let root = p.profile_dir.join("skills");
        skill(&root.join("normal"));
        for (i, path) in [
            ".ssh",
            ".gnupg",
            ".config/bipagents",
            ".env",
            "vault",
            "bridge-data",
            ".local/share/bipagents",
            "elsewhere",
        ]
        .iter()
        .enumerate()
        {
            skill(&home.join(path));
            symlink(home.join(path), root.join(format!("secret{i}"))).unwrap();
        }
        skill(&p.hub_dir.join("profiles/other/skills/no"));
        symlink(p.hub_dir.join("profiles/other/skills/no"), root.join("foreign")).unwrap();
        symlink("/etc", root.join("outside")).unwrap();
        let outside_home = home.parent().unwrap().join("outside-home");
        skill(&outside_home);
        symlink(outside_home, root.join("outside-home")).unwrap();
        symlink("cycle", root.join("cycle")).unwrap();
        fs::create_dir(home.join("empty")).unwrap();
        symlink(home.join("empty"), root.join("empty")).unwrap();
        let names = load_skills(p).into_iter().map(|s| s.name).collect::<Vec<_>>();
        assert_eq!(names, ["normal"]);
        assert_eq!(fs::read_dir(refresh(p).unwrap().0).unwrap().count(), 1);
    });
}

#[test]
fn unreadable_support_folder_is_pruned_without_breaking_other_skills() {
    // SAFETY: geteuid has no preconditions. Root can read mode 000.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    with_home(&["references"], |_, p| {
        let root = p.profile_dir.join("skills");
        skill(&root.join("podcast"));
        skill(&root.join("normal"));
        let refs = root.join("podcast/references");
        fs::create_dir(&refs).unwrap();
        fs::write(refs.join("facts"), "facts").unwrap();
        let mount = refresh(p).unwrap().0;
        assert!(mount.join("podcast/references/facts").exists());
        fs::set_permissions(&refs, fs::Permissions::from_mode(0o000)).unwrap();
        let mirrored = refresh(p);
        let guide = read(p, json!({"name":"podcast"}));
        fs::set_permissions(&refs, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(mirrored.unwrap().0, mount);
        assert!(guide.unwrap()["linked_files"]["references"].is_null());
        assert!(!mount.join("podcast/references").exists());
        for name in ["normal", "podcast"] {
            assert!(mount.join(name).join("scripts/x.py").is_file());
        }
    });
}
