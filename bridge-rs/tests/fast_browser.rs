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
    let view = fast_browser::view(&config, &[], "fr");
    assert_eq!(view["offer"], fast_browser::offer_words("fr"), "offered while never answered");
    assert_eq!((view["shown"].clone(), view["on"].clone()), (json!(true), json!(false)));
    let before = tree(&s.home);

    let failed = fast_browser::set(&s.shared, true, &s.run, &s.host).await.unwrap();
    assert!(failed.is_empty());
    let config = s.shared.get();
    let view = fast_browser::view(&config, &failed, "fr");
    assert_eq!(view["on"], true);
    let mut agents = view["agents"].as_array().unwrap().clone();
    agents.sort_by_key(|a| a["id"].as_str().unwrap().to_string());
    // Cuisine had the bridge's browser (the same browser, never a second one): taken over; Vie gets it
    assert_eq!(agents, vec![json!({"id": "cuisine", "state": "adopted"}), json!({"id": "vie", "state": "on"})]);

    let vie = s.home.join("profiles/vie");
    let text = read(&vie.join("config.yaml"));
    assert!(text.starts_with("# Hermes Agent configuration (mine)\nmodel:\n  default: glm-5.3  # the one I like\n"), "{text}");
    assert!(text.contains("  # my notes\n  notion:\n    command: npx\n") && text.contains("\nagent:\n  max_turns: 60\ntools:\n  tool_search:\n    defer:\n"), "{text}");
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
    assert_eq!(fast_browser::view(&s.shared.get(), &[], "fr")["agents"], json!([]));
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
    let view = fast_browser::view(&s.shared.get(), &[], "fr");
    assert!(view["agents"].as_array().unwrap().contains(&json!({"id": "cuisine", "state": "kept"})), "{view}");
    assert_eq!(read(&s.home.join("profiles/cuisine/config.yaml")), theirs);
    fast_browser::set(&s.shared, false, &s.run, &s.host).await.unwrap();
    assert_eq!(read(&s.home.join("profiles/cuisine/config.yaml")), theirs);
}

#[tokio::test]
async fn an_install_with_its_own_hermes_does_not_show_it() {
    let s = setup(false);
    assert!(!fast_browser::shown(&s.shared.get()));
    assert_eq!(fast_browser::view(&s.shared.get(), &[], "fr")["shown"], false);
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

/// What the installer's `browser add --all` wrote into an agent of theirs before 3/12 (Alex's aibox): the bridge's own
/// browser entry, Hermes' `browser.cdp_url` and `vault_only`, the skill (an older text), no `tools:` section at all
/// (Hermes' own config.yaml has none: lab of 4/12).
const OLD_INSTALLER: &str = "# Hermes Agent configuration (mine)\nbrowser:\n  inactivity_timeout: 120\n  cdp_url: http://127.0.0.1:19601\n  vault_only: true\nmodel:\n  default: glm-5.3  # the one I like\n  provider: custom\n\nmcp_servers:\n  bipagents:\n    url: http://127.0.0.1:8650/mcp\n  stealth:\n    command: /home/x/.local/share/bipagents/bin/bip-browser-mcp\n    args:\n    - /home/x/.local/share/bipagents/browsers/vie/mcp.json\n    connect_timeout: 90\n    timeout: 300\n  # my notes\n  notion:\n    command: npx\nplatform_toolsets:\n  api_server:\n  - browser\n";

#[tokio::test]
async fn an_agent_the_old_installer_wired_gets_no_second_entry_and_off_puts_that_state_back() {
    let s = setup(true);
    let vie = s.home.join("profiles/vie");
    std::fs::write(vie.join("config.yaml"), OLD_INSTALLER).unwrap();
    std::fs::create_dir_all(vie.join("skills/visible-browser")).unwrap();
    std::fs::write(vie.join("skills/visible-browser/SKILL.md"), "older skill\n").unwrap();
    let before = tree(&s.home);
    // the switch says off: what the old installer wrote is theirs now, and it lacks what makes it fast
    assert_eq!(fast_browser::view(&s.shared.get(), &[], "fr")["on"], false);

    fast_browser::set(&s.shared, true, &s.run, &s.host).await.unwrap();
    let text = read(&vie.join("config.yaml"));
    for (key, times) in [("\n  stealth:\n", 1), ("vault_only:", 1), ("tool_search:", 1), ("cdp_url:", 1), ("\n  bipagents:\n", 1), ("\ntools:\n", 1)] {
        assert_eq!(text.matches(key).count(), times, "{key} in {text}");
    }
    let data = pyyaml::load(&text).unwrap();
    let entry = pyyaml::to_json(data.get("mcp_servers").unwrap().get("stealth").unwrap());
    assert_eq!(entry["call_context"], true, "the offer's entry in place of the old one: {text}");
    let defer = pyyaml::to_json(data.get("tools").unwrap().get("tool_search").unwrap());
    assert!(defer["defer"].as_array().unwrap().contains(&json!("!mcp__stealth__navigate")), "{defer}");
    assert_eq!(read(&vie.join("skills/visible-browser/SKILL.md")), bipbridge::browsers::skill());
    let view = fast_browser::view(&s.shared.get(), &[], "fr");
    assert!(view["agents"].as_array().unwrap().contains(&json!({"id": "vie", "state": "adopted"})), "{view}");

    // again, a restart (its start, a reconcile): still one of each
    let on = tree(&s.home);
    fast_browser::set(&s.shared, true, &s.run, &s.host).await.unwrap();
    bipbridge::profile_files::own_browser(&vie, false);
    fast_browser::at_start(&s.shared.get());
    for agent in s.shared.get().agents.values() {
        bipbridge::profile_files::reconcile(&s.shared.get(), agent).unwrap();
    }
    assert_eq!(tree(&s.home), on);

    fast_browser::set(&s.shared, false, &s.run, &s.host).await.unwrap();
    assert_eq!(tree(&s.home), before, "the old installer's state byte for byte: its entries stay, they are theirs");
}

#[tokio::test]
async fn offered_until_answered_then_never_again() {
    let s = setup(true);
    assert!(fast_browser::offered(&s.shared.get()));
    fast_browser::answer(&s.shared.get()).await.unwrap();
    assert!(!fast_browser::offered(&s.shared.get()));
    assert!(fast_browser::view(&s.shared.get(), &[], "en").get("offer").is_none());
    // turned on then off from Réglages: still never offered again
    fast_browser::set(&s.shared, true, &s.run, &s.host).await.unwrap();
    fast_browser::set(&s.shared, false, &s.run, &s.host).await.unwrap();
    assert!(!fast_browser::offered(&s.shared.get()) && fast_browser::record(&s.shared.get()).answered);
    // not offered without a Hermes of their own
    let other = setup(false);
    assert!(!fast_browser::offered(&other.shared.get()));
    assert!(fast_browser::view(&other.shared.get(), &[], "fr").get("offer").is_none());
}

#[test]
fn the_offer_says_one_short_line_in_each_language() {
    for lang in ["fr", "en", "de", "es", "nl", "fr-FR"] {
        let words = fast_browser::offer_words(lang);
        let line = words["line"].as_str().unwrap();
        assert!(line.chars().count() <= 90, "{lang}: {line}");
        for banned in ["place", "pont", "serveur", "server", "Hermes", "jeton", "token", "session"] {
            assert!(!line.to_lowercase().contains(&banned.to_lowercase()), "{lang}: {line}");
        }
        assert!(!words["yes"].as_str().unwrap().is_empty() && !words["no"].as_str().unwrap().is_empty());
    }
    assert_eq!(fast_browser::offer_words("fr")["yes"], "Oui");
    assert_eq!(fast_browser::offer_words("fr")["no"], "Pas maintenant");
    assert_eq!(fast_browser::offer_words("nl")["no"], "Niet nu");
    for lang in ["fr", "en", "de", "es", "nl"] {
        assert!(fast_browser::failed_words(lang).chars().count() <= 90);
    }
}

/// Review of 4/12: on, then an update whose skill text changed, a restart, then off: nothing of ours left in their
/// Hermes (the start brings the skill and its record to the new text, so « off » still knows it as ours).
#[tokio::test]
async fn the_skill_updated_at_a_start_is_still_taken_away_at_off() {
    let s = setup(true);
    let before = tree(&s.home);
    fast_browser::set(&s.shared, true, &s.run, &s.host).await.unwrap();
    let vie = s.home.join("profiles/vie");
    let skill = vie.join("skills/visible-browser/SKILL.md");
    // as an older bridge wrote it: its text in the file and in the record
    std::fs::write(&skill, "older skill text\n").unwrap();
    let path = std::path::PathBuf::from(s.shared.get().data_dir()).join(fast_browser::RECORD);
    let mut record: serde_json::Value = serde_json::from_str(&read(&path)).unwrap();
    record["agents"]["vie"]["skill"] = json!("older skill text\n");
    std::fs::write(&path, record.to_string()).unwrap();

    bipbridge::profile_files::own_browser(&vie, false); // a new process
    fast_browser::at_start(&s.shared.get());
    assert_eq!(read(&skill), bipbridge::browsers::skill(), "the new text at the start");
    assert_eq!(fast_browser::record(&s.shared.get()).agents["vie"].skill.as_deref(), Some(bipbridge::browsers::skill()));

    fast_browser::set(&s.shared, false, &s.run, &s.host).await.unwrap();
    assert!(!skill.exists() && !vie.join("skills/visible-browser").exists(), "no skill of ours left");
    assert_eq!(tree(&s.home), before, "their Hermes byte for byte");
}

#[tokio::test]
async fn a_skill_the_person_changed_is_left_at_the_start() {
    let s = setup(true);
    fast_browser::set(&s.shared, true, &s.run, &s.host).await.unwrap();
    let skill = s.home.join("profiles/vie/skills/visible-browser/SKILL.md");
    let path = std::path::PathBuf::from(s.shared.get().data_dir()).join(fast_browser::RECORD);
    let mut record: serde_json::Value = serde_json::from_str(&read(&path)).unwrap();
    record["agents"]["vie"]["skill"] = json!("older skill text\n");
    std::fs::write(&path, record.to_string()).unwrap();
    std::fs::write(&skill, "mine now\n").unwrap();
    fast_browser::at_start(&s.shared.get());
    assert_eq!(read(&skill), "mine now\n");
}

#[tokio::test]
async fn an_agent_left_out_is_said_under_the_switch() {
    let s = setup(true);
    fast_browser::set(&s.shared, true, &s.run, &s.host).await.unwrap();
    let view = fast_browser::view(&s.shared.get(), &["vie".to_string()], "fr");
    assert_eq!(view["note"], fast_browser::failed_words("fr"));
    assert!(fast_browser::view(&s.shared.get(), &[], "fr").get("note").is_none());
}
