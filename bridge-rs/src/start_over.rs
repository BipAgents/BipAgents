//! « Remettre à zéro » where the place is (Alex 26/12: « je veux pas qu'une remise à 0 redonne une place »).
//! POST /v1/seat/start-over {body, signature}, without the bridge key: the signed « reset » order the seat agent would do
//! by a whole reinstall (seat-agent.py), with the new pairing secret and backup token. Refused: the seat agent does it.
//! The order is written on the disk ([`ORDER`]) and the bridge restarts. At start, before anything is read ([`finish`]):
//! containers gone, all that is not in [`STAYS`] set aside by renames, the settings made new, the pairing secret last. A
//! stop anywhere: begun again at the next start, nothing served until it is done. The rest is deleted behind ([`empty`]).

use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use axum::extract::State;
use axum::response::Response;
use serde_json::{json, Value};

use crate::app::AppState;
use crate::config::Config;
use crate::profile_files::write_atomic_with;
use crate::web::{self, ApiResult, HttpError};

/// The order under way (`setup`), then the number of the last one done: an old one is never done again.
const ORDER: &str = ".config/bipagents/start-over.json";
const TRASH: &str = ".bipagents-erased";
const UNITS: &str = "bipagents-bridge.* bipagents-backup* bipagents-hermes.* hermes-gateway.service* \
    bipagents-pocket.* bipagents-refresh-browser.* bipagents-update.* bipagents-search.* bipagents_*";
/// **The one list, what stays**: programs, the door's certificates (`lan`), the server's own settings. A file nobody
/// thought of goes. A folder of the home, the names that stay in it (`*`: any end); one listed itself is gone through.
const STAYS: &[(&str, &str)] = &[
    ("", "BipAgents .bipagents-reserve .bash_logout .bashrc .profile .zshrc .bipagents-erased"),
    (".config", "containers environment.d fish uv"),
    (".config/bipagents", "bridge.toml bridge.toml.lock browser-image.json updates.json start-over.json"),
    (".config/systemd/user", UNITS),
    (".config/systemd/user/default.target.wants", UNITS),
    (".config/systemd/user/sockets.target.wants", UNITS),
    (".config/systemd/user/timers.target.wants", UNITS),
    (".hermes", "shared hermes-agent installs tools skills SOUL.md config.yaml .env"), // the hub's, cleaned in `renew`
    (".local", "bin lib"),
    (".local/share", "containers systemd uv"), // containers: the images; podman takes the rest away
    (".local/share/bipagents", "bridge voices lan search migrations.json"),
    (".local/share/bipagents/sandbox-proxy/policy", "danger.bin blocklist.txt"), // public lists, long to fetch again
    (".local/state/bipagents", "rust-switch.json update.lock"),
];
/// What stays of bridge.toml, of the hub's config.yaml and of its .env: what the installer writes there, but the AI key.
const BRIDGE_KEYS: &str = "host port data_dir place_home cloud public_url pocket cron hermes browser media push lan \
    payments setup search";
const HUB_KEYS: &str = "gateway approvals terminal _config_version platform_toolsets known_plugin_toolsets agent \
    known_builtin_toolsets clarify tools nous model_catalog web model providers plugins skills";
const HUB_ENV: &str = "TERMINAL_ENV HERMES_DOCKER_BINARY API_SERVER_ENABLED API_SERVER_HOST API_SERVER_PORT \
    API_SERVER_KEY SEARXNG_URL";

fn among(names: &str, name: &str) -> bool {
    names.split_whitespace().any(|n| n.strip_suffix('*').map_or(n == name, |start| name.starts_with(start)))
}

fn read(path: &Path) -> Value {
    std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn write(path: &Path, value: Value) -> io::Result<()> {
    write_atomic_with(path, value.to_string().as_bytes(), 0o600)
}

/// The guichet's order checked as the seat agent does (seat-agent.py `accepted`), then written down for the next start.
/// None: not for this place now, or the seat agent's (keys to seal, an update under way, a place laid out otherwise).
fn accept(config: &Config, order: &Value, now: f64) -> Option<()> {
    let home = PathBuf::from(config.place_home.as_deref()?);
    let (server, seat) = crate::seat_nudge::own_doorbell(&config.nudge_dir)?;
    let (text, signature) = (order["body"].as_str()?, order["signature"].as_str()?);
    let signed = crate::seat_nudge::signed_by_the_guichet(&config.guichet_pub, text, signature);
    let body: Value = serde_json::from_str(text).ok()?;
    let (number, setup) = (body["order"].as_i64()?, &body["setup"]);
    crate::cloud_setup::decode_pair(setup["pair"].as_str()?)?;
    let ours = body["action"] == "reset" && body["server"] == json!(server) && body["seat"] == json!(seat);
    let new = body["expires"].as_f64()? > now && number > read(&home.join(ORDER))["order"].as_i64().unwrap_or(0);
    let plain = config.cloud && Path::new(&config.data_dir()) == home.join(".local/share/bipagents");
    let able = plain && config.hermes.rust_agent && !setup["keys"].is_object() && !setup["vault_keys"].is_object();
    let updating = std::fs::File::open(home.join(".local/state/bipagents/update.lock"))
        .is_ok_and(|lock| !crate::sealed_keys::flock(&lock, libc::LOCK_EX));
    let write = || write(&home.join(ORDER), json!({"order": number, "setup": setup})).ok();
    (signed && ours && new && able && !updating).then(write)?
}

pub(crate) async fn asked(State(state): State<AppState>, body: axum::body::Bytes) -> ApiResult<Response> {
    let order = serde_json::from_slice(&body).unwrap_or_default();
    accept(&state.config(), &order, crate::py::time_time())
        .ok_or_else(|| HttpError::new(403, "not here, or not now"))?;
    tracing::info!(target: "bipbridge::start_over", "the place starts again from nothing: restarting");
    std::thread::spawn(|| {
        // the answer first; systemd then kills what the bridge had started too (refused: its Restart= brings it back)
        std::thread::sleep(std::time::Duration::from_millis(100));
        let queued = run("systemctl", &["--user", "restart", "--no-block", "bipagents-bridge.service"]);
        std::process::exit(i32::from(queued.is_err()));
    });
    Ok(web::ok(json!({"ok": true})))
}

fn run(program: &str, args: &[&str]) -> io::Result<()> {
    let done = Command::new(program).args(args).stdin(Stdio::null()).output()?;
    done.status.success().then_some(()).ok_or_else(|| io::Error::other(format!("{program} {args:?}: {}", done.status)))
}

/// At start, before the config (`source`) is read: the order under way done (true), or none.
pub fn finish(source: &Path) -> io::Result<bool> {
    let asked = |home: &&Path| read(&home.join(ORDER))["setup"].is_object();
    let Some(home) = source.ancestors().nth(3).filter(asked) else { return Ok(false) };
    let order = read(&home.join(ORDER));
    // these reach all that is the account's: in its real home only (tests run in a folder of another's)
    if crate::py::home_of_uid().is_some_and(|h| Path::new(&h) == home) {
        stop()?;
    }
    let trash = home.join(TRASH).join(crate::py::token_hex(8));
    std::fs::create_dir_all(&trash)?;
    set_aside(home, "", &trash)?;
    renew(home, source, &order["setup"])?;
    write(&home.join(ORDER), json!({"order": order["order"]}))?;
    tracing::info!(target: "bipbridge::start_over", "the place is as new");
    Ok(true)
}

/// Everything of the agents' that runs, their containers with their volumes, and the account's temporary files.
fn stop() -> io::Result<()> {
    // the containers first: a browser's own stop waits for it, 5 s
    for what in ["rm --all --force --time 0 --volumes", "volume rm --all --force", "secret rm --all"] {
        run("podman", &what.split(' ').collect::<Vec<_>>())?;
    }
    let units = ["bipagents-browser-*", "bipagents-space-*", "bipagents-backup*.service", "bipagents-refresh*.service"];
    for act in [&["--user", "kill", "--signal=KILL"][..], &["--user", "stop"][..]] {
        let _ = run("systemctl", &[act, &units[..]].concat()); // (none runs: refused)
    }
    let me = std::fs::metadata("/proc/self")?.uid();
    for entry in ["/tmp", "/var/tmp"].iter().filter_map(|d| std::fs::read_dir(d).ok()).flatten().flatten() {
        if entry.metadata().is_ok_and(|m| m.uid() == me) {
            let _ = crate::erase::remove(&entry.path());
        }
    }
    Ok(())
}

/// What is not in [`STAYS`] under `folder` (from the home) moved to `trash`.
fn set_aside(home: &Path, folder: &str, trash: &Path) -> io::Result<()> {
    let stays = STAYS.iter().find(|(f, _)| *f == folder).map_or("", |(_, names)| *names);
    for entry in std::fs::read_dir(home.join(folder))? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let inner = if folder.is_empty() { name.clone() } else { format!("{folder}/{name}") };
        let through = STAYS.iter().any(|(f, _)| *f == inner || f.starts_with(&format!("{inner}/")));
        if through && entry.file_type()?.is_dir() {
            set_aside(home, &inner, trash)?;
        } else if !among(stays, &name) {
            std::fs::rename(entry.path(), trash.join(crate::py::token_hex(8)))?;
        }
    }
    Ok(())
}

/// The settings as the installer leaves them, with the order's; the pairing secret last (the guichet waits for it).
fn renew(home: &Path, source: &Path, setup: &Value) -> io::Result<()> {
    let mut bridge: toml::Table = std::fs::read_to_string(source)?.parse().map_err(io::Error::other)?;
    bridge.retain(|key, _| among(BRIDGE_KEYS, key));
    bridge.insert("bridge_key".into(), crate::py::token_urlsafe(32).into());
    write_atomic_with(source, bridge.to_string().as_bytes(), 0o600)?;
    let hub = home.join(".hermes");
    crate::profile_files::edit(&hub.join("config.yaml"), |data| {
        if let crate::agents_admin::pyyaml::Yaml::Map(entries) = data {
            entries.retain(|(key, _)| key.as_str().is_some_and(|k| among(HUB_KEYS, k)));
        }
    })
    .map_err(io::Error::other)?;
    let env = std::fs::read_to_string(hub.join(".env")).unwrap_or_default();
    let env = env.split_inclusive('\n').filter(|l| among(HUB_ENV, l.split('=').next().unwrap_or("")));
    write_atomic_with(&hub.join(".env"), env.collect::<String>().as_bytes(), 0o600)?;
    let folder = home.join(".config/bipagents");
    if let Value::Object(mut backup) = setup["backup"].clone() {
        backup.insert("password".into(), json!(crate::py::token_urlsafe(32)));
        write(&folder.join("backup.json"), Value::Object(backup))?;
    }
    write(&folder.join("setup-progress.json"), json!({"step": 1, "total": 1, "label": "Ready", "done": true}))?;
    write(&folder.join("setup.json"), json!({"pair": setup["pair"]}))
}

/// What was set aside deleted, whoever owns it (the containers' users too); what is left waits for the next start.
pub fn empty(config: &Config) -> std::thread::JoinHandle<()> {
    let trash = Path::new(config.place_home.as_deref().unwrap_or("/nowhere")).join(TRASH);
    std::thread::spawn(move || {
        let _ = trash.exists() && run("podman", &["unshare", "rm", "-rf", "--", &trash.to_string_lossy()]).is_ok();
        if let Err(error) = crate::erase::remove(&trash) {
            tracing::warn!(target: "bipbridge::start_over", %error, "what the place held before is not all deleted yet");
        }
    })
}

#[cfg(test)]
#[path = "start_over_tests.rs"]
mod tests;
