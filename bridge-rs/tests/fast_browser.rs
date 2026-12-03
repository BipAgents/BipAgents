//! « Navigateur rapide » on a Hermes the person brought (fast_browser.rs): turned on, each of their agents shown in the
//! app gets the offer's browser entry and skill, its browser made ready in the bridge's folders; turned off, their
//! files come back byte for byte. Its container is a fake `podman`, its commands recorded.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bipbridge::agents_admin::{pyyaml, Run};
use bipbridge::browsers::Host;
use bipbridge::config::{parse_config, SharedConfig};
use bipbridge::fast_browser;
use serde_json::json;

const VIE: &str = "# Hermes Agent configuration (mine)\nmodel:\n  default: glm-5.3  # the one I like\n  provider: custom\n\nmcp_servers:\n  bipagents:\n    url: http://127.0.0.1:8650/mcp\n    headers:\n      Authorization: Bearer x\n  # my notes\n  notion:\n    command: npx\n\nagent:\n  max_turns: 60\n";
const CUISINE: &str = "model:\n  default: glm-5.3\nmcp_servers:\n  bipagents:\n    url: http://127.0.0.1:8650/mcp\n  stealth:\n    command: podman\n    args: [exec, -i, bipagents-browser-cuisine, /opt/stealth/mcp.sh]\n";
const MAIN: &str = "model:\n  default: glm-5.3\n";

type Commands = Arc<Mutex<Vec<Vec<String>>>>;

struct Setup {
    shared: SharedConfig,
    home: PathBuf,
    run: Run,
    commands: Commands,
    host: Host,
    tmp: PathBuf,
    _dir: tempfile::TempDir,
}

fn setup(existing: bool) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let tmp = dir.path().to_path_buf();
    let home = tmp.join(".hermes");
    for (name, text) in [("vie", VIE), ("cuisine", CUISINE)] {
        std::fs::create_dir_all(home.join("profiles").join(name).join("skills")).unwrap();
        std::fs::write(home.join("profiles").join(name).join("config.yaml"), text).unwrap();
    }
    std::fs::write(home.join("config.yaml"), MAIN).unwrap();
    let path = tmp.join("bridge.toml");
    std::fs::write(&path, "# bridge\n").unwrap();
    if existing {
        std::fs::write(tmp.join("existing-hermes.json"), r#"{"preexisting": true, "gateway": "service"}"#).unwrap();
    }
    let mut data = common::config_dict(&tmp, &common::Urls::default());
    data["hermes"] = json!({"bin": "/opt/hermes", "home": home.to_string_lossy(), "hub_url": "http://127.0.0.1:8642"});
    data["browser"] = json!({"enabled": true, "runtime": "podman", "root": tmp.join("browsers").to_string_lossy(),
                             "first_port": 19600, "language": "fr-FR", "timezone": "Europe/Paris", "gpu": "none"});
    for name in ["Vie", "Cuisine"] {
        data["agents"][name] = json!({"hermes_url": format!("http://127.0.0.1:8642/p/{}", name.to_lowercase()),
                                     "hermes_key": "b".repeat(32)});
    }
    let config = parse_config(&data, Some(&path.to_string_lossy())).unwrap();
    bipbridge::profile_files::set_hands_off(bipbridge::profile_files::hands_off_home(&config));
    let commands: Commands = Arc::default();
    let seen = commands.clone();
    let run: Run = Arc::new(move |args: Vec<String>, _env: BTreeMap<String, String>| {
        seen.lock().unwrap().push(args);
        Box::pin(async { Ok(String::new()) })
    });
    let host = Host {
        system: "Linux".into(),
        runtime: Some("/usr/bin/podman".into()),
        unit_dir: tmp.join("units"),
        is_free: Arc::new(|_| true),
        exec: Arc::new(|_| Box::pin(async { 0 })),
    };
    Setup { shared: SharedConfig::new(config), home, run, commands, host, tmp, _dir: dir }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// Every file of the person's Hermes home, by its path under it.
fn tree(home: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(".bipagents-profile.lock") {
                continue; // the profile's lock file (the bridge's, empty)
            }
            if path.is_dir() {
                out.insert(path.strip_prefix(root).unwrap().join(""), Vec::new());
                walk(root, &path, out);
            } else {
                out.insert(path.strip_prefix(root).unwrap().to_path_buf(), std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(home, home, &mut out);
    out
}

#[tokio::test]
async fn on_gives_their_agents_the_browser_and_off_puts_every_file_back() {
    let s = setup(true);
    let config = s.shared.get();
    assert!(fast_browser::shown(&config));
    assert_eq!(fast_browser::view(&config, &[]), json!({"shown": true, "on": false, "agents": []}));
    let before = tree(&s.home);

    let failed = fast_browser::set(&s.shared, true, &s.run, &s.host).await.unwrap();
    assert!(failed.is_empty());
    let config = s.shared.get();
    let view = fast_browser::view(&config, &failed);
    assert_eq!(view["on"], true);
    let mut agents = view["agents"].as_array().unwrap().clone();
    agents.sort_by_key(|a| a["id"].as_str().unwrap().to_string());
    // Cuisine had the bridge's browser (the same browser, never a second one): taken over; Vie gets it
    assert_eq!(agents, vec![json!({"id": "cuisine", "state": "adopted"}), json!({"id": "vie", "state": "on"})]);

    let vie = s.home.join("profiles/vie");
    let text = read(&vie.join("config.yaml"));
    assert!(text.starts_with("# Hermes Agent configuration (mine)\nmodel:\n  default: glm-5.3  # the one I like\n"), "{text}");
    assert!(text.contains("  # my notes\n  notion:\n    command: npx\n") && text.ends_with("\nagent:\n  max_turns: 60\n"), "{text}");
    let data = pyyaml::load(&text).unwrap();
    let entry = pyyaml::to_json(data.get("mcp_servers").unwrap().get("stealth").unwrap());
    assert_eq!(entry["args"], json!([s.tmp.join("browsers/vie/mcp.json").to_string_lossy()]));
    assert!(entry["command"].as_str().unwrap().ends_with("bip-browser-mcp"));
    assert_eq!(entry["call_context"], true);
    assert_eq!(entry["tools"], json!({"exclude": ["get_instance_state"], "resources": false, "prompts": false}));
    // nothing else of theirs: no Hermes command, no browser settings of Hermes' own, no main profile change
    assert!(data.get("browser").is_none());
    assert!(!s.commands.lock().unwrap().iter().any(|c| c.first().is_some_and(|b| b.ends_with("hermes"))));
    assert_eq!(read(&s.home.join("config.yaml")), MAIN);
    let cuisine = read(&s.home.join("profiles/cuisine/config.yaml"));
    assert!(cuisine.contains("bip-browser-mcp") && cuisine.starts_with("model:\n  default: glm-5.3\nmcp_servers:\n  bipagents:\n"), "{cuisine}");
    assert_eq!(read(&vie.join("skills/visible-browser/SKILL.md")), bipbridge::browsers::skill());
    // its browser in the bridge's folders, started on its first use (bip-browser-mcp's settings with their bounds)
    let settings: serde_json::Value = serde_json::from_str(&read(&s.tmp.join("browsers/vie/mcp.json"))).unwrap();
    assert!(settings["ready_seconds"].as_f64().is_some() && settings["idle"].as_u64() == Some(600));
    // its Bureau
    let vie_agent = config.agent(Some("vie")).unwrap();
    assert!(vie_agent.desktop_vnc.as_deref().is_some_and(|v| v.starts_with("tcp://127.0.0.1:")));
    assert!(read(&s.tmp.join("bridge.toml")).contains("desktop_vnc"));

    // again: nothing changes in their files
    let on = tree(&s.home);
    fast_browser::set(&s.shared, true, &s.run, &s.host).await.unwrap();
    assert_eq!(tree(&s.home), on);

    // a reconcile (the bridge's start, a vault change) keeps it, and changes nothing else of theirs
    for agent in s.shared.get().agents.values() {
        bipbridge::profile_files::reconcile(&s.shared.get(), agent).unwrap();
    }
    assert_eq!(tree(&s.home), on);

    s.commands.lock().unwrap().clear();
    let failed = fast_browser::set(&s.shared, false, &s.run, &s.host).await.unwrap();
    assert!(failed.is_empty());
    assert_eq!(tree(&s.home), before, "their Hermes home byte for byte as it was");
    assert_eq!(fast_browser::view(&s.shared.get(), &[]), json!({"shown": true, "on": false, "agents": []}));
    assert!(s.shared.get().agent(Some("vie")).unwrap().desktop_vnc.is_none());
    assert!(s.commands.lock().unwrap().contains(&vec!["systemctl".into(), "--user".into(), "stop".into(),
                                                       "bipagents-browser-vie".into()]));
    assert!(s.tmp.join("browsers/vie").is_dir(), "its folder (logins) kept for a next time");
    // off again: nothing to do
    fast_browser::set(&s.shared, false, &s.run, &s.host).await.unwrap();
    assert_eq!(tree(&s.home), before);
}

#[tokio::test]
async fn a_server_of_theirs_named_stealth_is_kept_as_it_is() {
    let s = setup(true);
    let theirs = "model:\n  default: glm-5.3\nmcp_servers:\n  bipagents:\n    url: http://127.0.0.1:8650/mcp\n  stealth:\n    url: https://my.own/mcp\n";
    std::fs::write(s.home.join("profiles/cuisine/config.yaml"), theirs).unwrap();
    fast_browser::set(&s.shared, true, &s.run, &s.host).await.unwrap();
    let view = fast_browser::view(&s.shared.get(), &[]);
    assert!(view["agents"].as_array().unwrap().contains(&json!({"id": "cuisine", "state": "kept"})), "{view}");
    assert_eq!(read(&s.home.join("profiles/cuisine/config.yaml")), theirs);
    fast_browser::set(&s.shared, false, &s.run, &s.host).await.unwrap();
    assert_eq!(read(&s.home.join("profiles/cuisine/config.yaml")), theirs);
}

#[tokio::test]
async fn an_install_with_its_own_hermes_does_not_show_it() {
    let s = setup(false);
    assert!(!fast_browser::shown(&s.shared.get()));
    assert_eq!(fast_browser::view(&s.shared.get(), &[])["shown"], false);
}

#[tokio::test]
async fn the_entry_is_kept_up_to_date_after_the_bridge_restarts() {
    let s = setup(true);
    fast_browser::set(&s.shared, true, &s.run, &s.host).await.unwrap();
    let vie = s.home.join("profiles/vie");
    // an older version's program (an update moved the binaries): a new start's reconcile follows
    let text = read(&vie.join("config.yaml"));
    let command = pyyaml::to_json(pyyaml::load(&text).unwrap().get("mcp_servers").unwrap().get("stealth").unwrap())["command"]
        .as_str()
        .unwrap()
        .to_string();
    std::fs::write(vie.join("config.yaml"), text.replace(&command, "/opt/bip-old/bip-browser-mcp")).unwrap();
    bipbridge::profile_files::own_browser(&vie, false); // what a new process starts with
    fast_browser::at_start(&s.shared.get());
    bipbridge::profile_files::edit(&vie.join("config.yaml"), |data| bipbridge::browsers::with_proxy(data, "/opt/bip-new/bip-browser-mcp"))
        .unwrap();
    let text = read(&vie.join("config.yaml"));
    assert!(text.contains("command: /opt/bip-new/bip-browser-mcp"), "{text}");
    assert!(text.starts_with("# Hermes Agent configuration (mine)\n"));
    fast_browser::set(&s.shared, false, &s.run, &s.host).await.unwrap();
    assert_eq!(read(&vie.join("config.yaml")), VIE);
}
