//! Opt in on a Linux host with SELinux enforcing, rootless Podman, Python + PyYAML
//! and the sandbox image available locally: cargo test --test agent_workspace -- --ignored.
#![cfg(target_os = "linux")]
use bipbridge::agent_runtime::{builtin_tools, migrate, profile, sandbox_exec as terminal};
use bipbridge::config::{AgentConfig, Config};
use serde_json::json;
use std::{fs, path::Path, process::Command};

fn label(path: &Path) -> String {
    let output = Command::new("stat").args(["-c", "%C"]).arg(path).output().unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap().trim().into()
}

fn podman(args: &[&str]) -> String {
    let out = Command::new("podman").args(args).output().unwrap();
    assert!(out.status.success(), "podman {:?}: {}", args, String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().into()
}

async fn check(switched: bool) {
    assert_eq!(fs::read_to_string("/sys/fs/selinux/enforce").unwrap().trim(), "1");
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let hub = home.join(".hermes");
    let dir = hub.join("profiles/bip");
    let workspace = dir.join("workspace");
    let shared = home.join("shared");
    fs::create_dir(&shared).unwrap();
    let mut cfg = Config::with_key("test");
    cfg.hermes.home = hub.to_string_lossy().into_owned();
    cfg.hermes.isolated = false;
    cfg.outbox.db_path = home.join(".local/share/bipagents/bridge.db").to_string_lossy().into_owned();
    let agent = AgentConfig { name: "bip".into(), ..Default::default() };
    cfg.agents.insert(agent.name.clone(), agent.clone());
    if switched {
        fs::create_dir_all(&workspace).unwrap();
        fs::write(workspace.join("before"), "before").unwrap();
        fs::hard_link(workspace.join("before"), workspace.join("internal")).unwrap();
        fs::write(dir.join("config.yaml"), "model:\n  default: test\nterminal:\n  backend: docker\n").unwrap();
        fs::write(dir.join("SOUL.md"), "Bip").unwrap();
        let backup = migrate::backup_place_before_switch(&cfg, None).unwrap();
        cfg.hermes.rust_agent = true;
        migrate::finalize_after_verify(&cfg, Some(&backup)).unwrap();
    } else {
        assert!(Command::new("python3")
            .current_dir("../installer")
            .env("HOME", home)
            .env_remove("HERMES_HOME")
            .args([
                "-B",
                "-c",
                r#"
from bipinstall.hermes import Runner, Model, setup_rust_hub, create_rust_agent
r, model = Runner(), Model("openrouter", "test")
setup_rust_hub(r, model, sandbox="podman")
create_rust_agent(r, "bip", description="test", soul="Bip", model=model, sandbox="podman")
"#
            ])
            .status()
            .unwrap()
            .success());
        cfg.hermes.rust_agent = true;
        assert!(!workspace.exists());
    }
    let mut p = profile::load_profile(&cfg, &agent);
    assert!(!p.coexist_hermes);
    assert_eq!(p.terminal.cwd, workspace);
    p.terminal.docker_binary = "podman".into();
    p.terminal.docker_network = Some("none".into());
    p.terminal.docker_volumes.push(format!("{}:/partage/Docs:ro", shared.display()));
    // A tempdir's usual user_tmp_t can mask the bug. Set an ordinary home
    // context on the disposable profile before the bridge creates its workspace.
    assert!(Command::new("chcon").args(["-R", "-t", "data_home_t"]).arg(&dir).status().unwrap().success());
    let witnesses = [home, &hub, &hub.join("profiles"), &dir, &dir.join("config.yaml"), &shared];
    let labels = witnesses.map(label);
    let name = terminal::persistent_container_name(&p);
    let run = |cmd: &'static str| {
        let p = &p;
        let cfg = &cfg;
        async move {
            let args = json!({"command":cmd});
            terminal::exec_sandboxed_terminal(cfg, p, args.as_object().unwrap(), None).await.unwrap()
        }
    };
    let stop = || {
        let p = &p;
        async move {
            builtin_tools::exec_process_manage(p, json!({"action":"kill"}).as_object().unwrap()).await.unwrap();
        }
    };
    let inspect = || podman(&["inspect", "-f", "{{.ID}}", &name]);
    let out = run("ls -la && printf plan > plan.txt && cat plan.txt").await;
    let id = inspect();
    let skills = podman(&["inspect", "-f", r#"{{index .Config.Labels "bipagents.skills"}}"#, &name]);
    // A compatible running container has no reason to walk or relabel its files.
    let outside = home.join("outside");
    fs::write(&outside, "witness").unwrap();
    let before = label(&outside);
    fs::hard_link(&outside, workspace.join("linked")).unwrap();
    let second = run("cat plan.txt").await;
    let same = id == inspect();
    stop().await;
    eprintln!(
        "switch={switched} workspace={} {}\n{out}\nparents/shared unchanged={}",
        workspace.display(),
        label(&workspace),
        witnesses.map(label) == labels
    );
    assert!(out.starts_with("exit_code: 0") && second.contains("plan"), "{out} {second}");
    assert!(same);
    let args = json!({"command":"true"});
    let err = terminal::exec_sandboxed_terminal(&cfg, &p, args.as_object().unwrap(), None).await.unwrap_err();
    eprintln!("reused={same}, restart refused={err}, exterior {before} -> {}", label(&outside));
    assert!(err.contains("hard link outside workspace"));
    assert_eq!(label(&outside), before);
    fs::remove_file(workspace.join("linked")).unwrap();
    assert_eq!(fs::read(workspace.join("plan.txt")).unwrap(), b"plan");
    assert!(label(&workspace).contains(":container_file_t:"));
    if switched {
        assert_eq!(fs::read(workspace.join("before")).unwrap(), b"before");
        // A persistent container from 1943f9293 already has the matching skills label.
        let old = podman(&[
            "run",
            "-d",
            "--rm",
            "--network",
            "none",
            "--name",
            &name,
            "--label",
            &format!("bipagents.skills={skills}"),
            "-v",
            &format!("{}:/workspace:rw", workspace.display()),
            &p.terminal.docker_image,
            "sleep",
            "120",
        ]);
        let out = run("cat before && printf updated > plan.txt").await;
        let new = inspect();
        stop().await;
        eprintln!("renewed old={old} new={new} {out}");
        assert_ne!(old, new);
        assert!(out.starts_with("exit_code: 0") && out.contains("before"), "{out}");
        assert_eq!(fs::read(workspace.join("plan.txt")).unwrap(), b"updated");
    }
    // A manually supplied workspace must remain the sole mount at this
    // destination. It belongs to the person and must not acquire a private label.
    let mut manual = p.clone();
    manual.terminal.docker_volumes.push(format!("{}:/workspace/:ro", shared.display()));
    let args = json!({"command":"true"});
    let _ = terminal::exec_sandboxed_terminal(&cfg, &manual, args.as_object().unwrap(), None).await.unwrap();
    let first = inspect();
    let mounts = podman(&["inspect", "-f", "{{json .Mounts}}", &name]);
    let _ = terminal::exec_sandboxed_terminal(&cfg, &manual, args.as_object().unwrap(), None).await.unwrap();
    let second = inspect();
    stop().await;
    assert_eq!(first, second);
    let list: serde_json::Value = serde_json::from_str(&mounts).unwrap();
    let mount = list
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["Destination"].as_str().is_some_and(|s| Path::new(s) == Path::new("/workspace")))
        .unwrap_or_else(|| panic!("{mounts}"));
    assert_eq!(mount["Source"], shared.to_str().unwrap());
    assert_eq!(mount["RW"], false);
    eprintln!("explicit mount {mount}");
    for (path, before) in witnesses.iter().zip(labels.iter()) {
        eprintln!("{} {} -> {}", path.display(), before, label(path));
    }
    assert_eq!(witnesses.map(label), labels);
}

#[tokio::test]
#[ignore = "requires enforcing SELinux, rootless Podman and the local sandbox image"]
async fn selinux_fresh_rust_agent() {
    check(false).await;
}

#[tokio::test]
#[ignore = "requires enforcing SELinux, rootless Podman and the local sandbox image"]
async fn selinux_switch_from_12() {
    check(true).await;
}
