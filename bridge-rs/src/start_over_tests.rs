use super::*;
use base64::Engine as _;
use ring::signature::{Ed25519KeyPair, KeyPair};

const WITNESS: &str = "LYNX-temoin-7291";
const NOW: f64 = 1_800_000_000.0;

fn put(home: &Path, name: &str, text: &str) {
    let path = home.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A place of the offer someone used: what the installer put there, and the witness everywhere else.
fn place() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let h = home.display();
    put(home, ".config/bipagents/bridge.toml", &format!(
        "bridge_key = \"old\"\nport = 8643\ndata_dir = \"{h}/.local/share/bipagents\"\ncloud = true\n\
         public_url = \"https://p1.example\"\n[hermes]\nrust_agent = true\nhome = \"{h}/.hermes\"\n\
         hub_url = \"http://127.0.0.1:8642\"\n[model]\nhealth_url = \"https://r.example\"\nhealth_key = \"{WITNESS}\"\n\
         [setup]\nfile = \"{h}/.config/bipagents/setup.json\"\nprogress = \"{h}/.config/bipagents/setup-progress.json\"\n\
         nudge_dir = \"{h}/BipAgents/nudge\"\nguichet_pub = \"{h}/BipAgents/guichet.pub\"\n[notebook]\nwords = \"{WITNESS}\"\n\
         [agents.vie]\ndisplay_name = \"{WITNESS}\"\nhermes_url = \"http://127.0.0.1:8642/p/vie\"\nhermes_key = \"k\"\n"));
    put(home, ".hermes/config.yaml", &format!("terminal:\n  backend: docker\nmcp_servers:\n  x: {WITNESS}\n"));
    put(home, ".hermes/.env", &format!("API_SERVER_KEY=hub\nCUSTOM_MODEL_API_KEY={WITNESS}\nMY_KEY={WITNESS}\n"));
    for kept in [
        "BipAgents/install.sh",
        ".local/share/bipagents/bridge/k/bipbridge",
        ".local/share/bipagents/lan/place-key.pem",
        ".hermes/skills/web/SKILL.md",
        ".config/systemd/user/bipagents-bridge.service",
        ".local/bin/uv",
        ".config/systemd/user/bipagents_door.slice",
        ".local/state/bipagents/rust-switch.json",
        ".local/share/bipagents/sandbox-proxy/policy/danger.bin",
    ] {
        put(home, kept, "program");
    }
    let data = crate::erase::FILES
        .iter()
        .map(|(name, _)| *name)
        .filter(|name| !["lan", "search", "sandbox-proxy"].contains(name));
    for name in data {
        put(home, &format!(".local/share/bipagents/{name}"), WITNESS);
    }
    for name in [
        ".bash_history",
        "notes/a.txt",
        ".cache/restic/x",
        ".hermes/profiles/vie/memories/MEMORY.md",
        ".hermes/state.db",
        ".hermes/logs/agent.log",
        ".hermes/nobody-thought-of-it",
        ".config/bipagents/bridge.toml.last-good",
        ".config/bipagents/backup.json",
        ".config/bipagents/device.key",
        ".config/other/x",
        ".local/state/hermes/x",
        ".local/state/bipagents/used",
        ".local/share/bipagents/space/keyservice.json",
        ".local/share/new/x",
        ".local/share/bipagents/sandbox-proxy/policy/sites.json",
        ".config/systemd/user/bipagents-browser-vie.service",
        ".config/systemd/user/default.target.wants/bipagents-space-vie.service",
    ] {
        put(home, name, WITNESS);
    }
    // as a disk's own: a folder this account can't move elsewhere
    let own = home.join("lost+found");
    std::fs::create_dir(&own).unwrap();
    std::fs::set_permissions(&own, std::os::unix::fs::PermissionsExt::from_mode(0o500)).unwrap();
    dir
}

/// Where the witness is still read under `folder`, what is set aside left out.
fn found(folder: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap().flatten().filter(|e| e.file_name() != TRASH) {
        match std::fs::read(entry.path()) {
            Ok(text) if String::from_utf8_lossy(&text).contains(WITNESS) => out.push(entry.path()),
            Ok(_) => {}
            Err(_) => out.extend(found(&entry.path())),
        }
    }
    out
}

fn config(home: &Path) -> Config {
    crate::config::load_config(home.join(".config/bipagents/bridge.toml").to_str()).unwrap()
}

/// The guichet's signature of a reset order for place 3 of « srv », and what the seat agent leaves for the bridge.
fn guichet(home: &Path) -> impl Fn(Value) -> Value {
    let pair = Ed25519KeyPair::from_seed_unchecked(&[7u8; 32]).unwrap();
    let mut der = vec![0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00];
    der.extend_from_slice(pair.public_key().as_ref());
    let b64 = base64::engine::general_purpose::STANDARD;
    put(
        home,
        "BipAgents/guichet.pub",
        &format!("-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n", b64.encode(der)),
    );
    let bell = config(home).nudge_dir;
    std::fs::create_dir_all(&bell).unwrap();
    std::fs::write(bell.join("server"), "srv\n").unwrap();
    std::fs::write(bell.join("3"), "").unwrap();
    move |changed: Value| {
        let mut body = json!({"order": 12, "server": "srv", "seat": 3, "action": "reset", "expires": NOW as i64 + 60,
            "setup": {"pair": crate::py::token_urlsafe(32), "backup": {"url": "https://g.example", "token": "t"}}});
        body.as_object_mut().unwrap().extend(changed.as_object().unwrap().clone());
        let body = body.to_string();
        json!({"signature": base64::engine::general_purpose::STANDARD.encode(pair.sign(body.as_bytes())), "body": body})
    }
}

#[test]
fn everything_goes_but_the_programs_and_the_place_is_as_new() {
    let dir = place();
    let home = dir.path();
    let source = home.join(".config/bipagents/bridge.toml");
    assert!(!finish(&source).unwrap(), "no order: nothing done");
    assert!(found(home).len() > 100);
    let order = guichet(home)(json!({}));
    accept(&config(home), &order, NOW).unwrap();
    // cut off right in the middle: a part already set aside, the config not made yet
    let trash = home.join(TRASH).join("before");
    std::fs::create_dir_all(&trash).unwrap();
    set_aside(home, ".local/share", &trash).unwrap();
    assert!(finish(&source).unwrap(), "finished at the next start");
    assert_eq!(found(home), Vec::<PathBuf>::new(), "the witness is nowhere in the place");
    let new = config(home);
    assert!(
        new.agents.is_empty() && new.bridge_key.len() > 40 && new.port == 8643 && new.cloud && new.hermes.rust_agent
    );
    let setup: Value = serde_json::from_str::<Value>(order["body"].as_str().unwrap()).unwrap()["setup"].clone();
    assert_eq!(read(&home.join(".config/bipagents/setup.json"))["pair"], setup["pair"], "the new pairing secret");
    assert!(crate::cloud_setup::progress_of(&new).unwrap().done);
    let backup = read(&home.join(".config/bipagents/backup.json"));
    assert!(backup["token"] == "t" && backup["password"].as_str().unwrap().len() > 40, "{backup}");
    assert_eq!(std::fs::read_to_string(home.join(".hermes/config.yaml")).unwrap(), "terminal:\n  backend: docker\n");
    assert_eq!(std::fs::read_to_string(home.join(".hermes/.env")).unwrap(), "API_SERVER_KEY=hub\n");
    for kept in [
        "BipAgents/install.sh",
        ".local/share/bipagents/bridge/k/bipbridge",
        ".local/share/bipagents/lan/place-key.pem",
        ".hermes/skills/web/SKILL.md",
        ".config/systemd/user/bipagents-bridge.service",
        ".local/state/bipagents/rust-switch.json",
        ".local/share/bipagents/sandbox-proxy/policy/danger.bin",
    ] {
        assert!(home.join(kept).is_file(), "{kept}");
    }
    empty(&new).join().unwrap();
    assert!(!home.join(TRASH).exists(), "what was set aside is deleted");
    // done once: neither at the next start, nor by the same order sent again
    assert!(!finish(&source).unwrap());
    assert_eq!(accept(&new, &order, NOW), None);
}

/// Review of 26/12: the order's file dropped in a home that is not the offer's emptied it at the next start.
#[test]
fn a_file_dropped_in_a_home_never_empties_it() {
    let dir = place();
    let home = dir.path();
    let source = home.join(".config/bipagents/bridge.toml");
    let order = guichet(home)(json!({}));
    let setup = serde_json::from_str::<Value>(order["body"].as_str().unwrap()).unwrap()["setup"].clone();
    let before = found(home).len();
    let mut forged = order.clone();
    forged["signature"] = json!(base64::engine::general_purpose::STANDARD.encode([0u8; 64]));
    // as the first version wrote it, and signed by nobody: a place of the offer, but no order of the guichet's
    for dropped in [json!({"order": 12, "setup": setup}), json!({"order": 12, "signed": forged})] {
        write(&home.join(ORDER), dropped).unwrap();
        assert!(!finish(&source).unwrap());
    }
    // the guichet's own order, in a home that is not the offer's
    write(&home.join(ORDER), json!({"order": 12, "signed": order})).unwrap();
    let toml = std::fs::read_to_string(&source).unwrap();
    std::fs::write(&source, toml.replace("cloud = true", "cloud = false")).unwrap();
    assert!(!finish(&source).unwrap());
    assert_eq!(found(home).len(), before, "nothing moved");
    std::fs::write(&source, toml).unwrap();
    // begun, then unreadable: never served half empty
    std::fs::create_dir_all(home.join(TRASH)).unwrap();
    write(&home.join(ORDER), json!({"order": 12, "signed": forged})).unwrap();
    assert!(finish(&source).is_err());
}

#[test]
fn only_the_guichets_order_for_this_place_now_is_taken() {
    let dir = place();
    let home = dir.path();
    let signed = guichet(home);
    let said = |order: &Value| accept(&config(home), order, NOW);
    for wrong in [
        json!({"server": "other"}),
        json!({"seat": 4}),
        json!({"action": "remove"}),
        json!({"expires": NOW}),
        json!({"order": 0}),
        json!({"setup": {"pair": "short"}}),
    ] {
        assert_eq!(said(&signed(wrong.clone())), None, "{wrong}");
    }
    let mut forged = signed(json!({}));
    forged["body"] = json!(forged["body"].as_str().unwrap().replace("\"order\":12", "\"order\":13"));
    assert_eq!(said(&forged), None, "changed after it was signed");
    let encrypted = json!({"setup": {"pair": crate::py::token_urlsafe(32), "keys": {"url": "https://k.example"}}});
    assert_eq!(said(&signed(encrypted)), None, "an encrypted space: the seat agent's");
    let lock = home.join(".local/state/bipagents/update.lock");
    std::fs::write(&lock, "").unwrap();
    let held = std::fs::File::open(&lock).unwrap();
    // SAFETY: flock on a descriptor held by this test.
    assert_eq!(unsafe { libc::flock(std::os::fd::AsRawFd::as_raw_fd(&held), libc::LOCK_EX) }, 0);
    assert_eq!(said(&signed(json!({}))), None, "an update under way");
    // let go by name: another test's program being started holds a copy of `held` for a moment (the public CI, 27/12)
    // SAFETY: flock on a descriptor held by this test.
    assert_eq!(unsafe { libc::flock(std::os::fd::AsRawFd::as_raw_fd(&held), libc::LOCK_UN) }, 0);
    accept(&config(home), &signed(json!({})), NOW).unwrap();
}
