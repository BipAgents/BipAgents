//! The agents' proxy's policy (bridge side): who each sandbox and browser is, the connectors' own entries, the limits,
//! the phone exit's sites. An isolated sandbox (sandbox.rs) reaches the internet only through the proxy
//! `bipagents-egress` (egress/src/main.rs), which knows each sandbox by its address on the sandboxes'
//! network (the policy's `sandboxes`, from podman: `refresh_sandboxes`) and the agent's visible browser by its address
//! on the browsers' network (send_guard.rs), so it knows which agent asks. Until 22/11 each sandbox's proxy variables
//! carried its own credentials; they carry none now: the token stays here, its digest in the proxy's file.
//!
//! **No site needs the person's OK** (owner, 09/12/2026: « il faut retirer toutes les validations de demandes d'envoi
//! de données sur les sites… même des petits sites ont des liens avec d'autres sites / apps externes et on valide des
//! trucs qu'on sait pas »). Until then a send past a small volume to a site not in the agent's « Sites autorisés » was
//! cut and raised a card « … veut envoyer des données à exemple.com », the agent could ask with
//! `sandbox_sites_request`, and the browser's first form to each host asked « Envoyer sur ce site ? »: one card per
//! exact host, so one shop with its tracker and its ordering platform asked three cards and more (Terra Moka, 09/12).
//! All of it is gone, « Sites autorisés » with it; what replaced it is the quick check (send_check.rs): a known-bad
//! site, a secret, a card's number or an encoded blob leaving, refused with the agent saying so in one sentence.
//!
//! `<data>/sandbox-sites.json` (0600) keeps each agent's token; `<data>/sandbox-proxy/policy/sites.json` is what the
//! proxy reads (the tokens' SHA-256, the connectors' hosts, the limits, the browsers' and the sandboxes' addresses;
//! mounted read-only), beside the danger lists' digests (`danger.bin`) and the offer's blocklist;
//! `<data>/sandbox-proxy/reports/` what it writes (`sends.jsonl`: the sandbox addresses it doesn't know yet,
//! `{"kind": "who"}`; `usage.json`: today's counts).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::app::AppState;
use crate::config::Config;
use crate::{py, Dict};

const WATCH_EVERY: Duration = Duration::from_secs(3);
const REPORTS_MAX: u64 = 512 * 1024;

/// Generic second levels under which a `*.` would open anybody's domain.
const OPEN_SECOND_LEVELS: [&str; 10] = ["co", "com", "net", "org", "edu", "ac", "ltd", "plc", "me", "nom"];
/// Hosting where anybody gets a subdomain: never under a `*.`.
/// The shop platforms (review of fix-cards-lab-rehearsal, 18/11: a purchase watcher's shop) are those where each
/// merchant's shop is a subdomain of the platform's own: myshopify.com (Shopify), wixsite.com (Wix), square.site
/// (Square Online), mybigcartel.com (Big Cartel), company.site (Ecwid), sumupstore.com (SumUp), squarespace.com,
/// webflow.io, wordpress.com. Not etsy.com nor amazon: one company's site, shops under paths.
const SHARED_HOSTING: [&str; 33] = [
    "github.io",
    "githubusercontent.com",
    "gitlab.io",
    "herokuapp.com",
    "amazonaws.com",
    "cloudfront.net",
    "azurewebsites.net",
    "blob.core.windows.net",
    "appspot.com",
    "web.app",
    "firebaseapp.com",
    "googleusercontent.com",
    "storage.googleapis.com",
    "blogspot.com",
    "workers.dev",
    "pages.dev",
    "vercel.app",
    "netlify.app",
    "onrender.com",
    "fly.dev",
    "ngrok.io",
    "ngrok-free.app",
    "glitch.me",
    "repl.co",
    "myshopify.com",
    "wixsite.com",
    "square.site",
    "mybigcartel.com",
    "company.site",
    "sumupstore.com",
    "squarespace.com",
    "webflow.io",
    "wordpress.com",
];
/// Names of this machine or its networks.
const LOCAL_SUFFIXES: [&str; 9] =
    ["localhost", "local", "internal", "lan", "home", "arpa", "test", "invalid", "localdomain"];

static LOCK: Mutex<()> = Mutex::new(());

// --- the store -----------------------------------------------------------------------------------------------------

/// What is kept (the lists of validated sites, refusals and cards of before 09/12 are dropped at the next write).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Store {
    #[serde(default)]
    pub agents: BTreeMap<String, AgentSites>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentSites {
    #[serde(default)]
    pub token: String,
}

fn store_path(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join("sandbox-sites.json")
}

/// The proxy's folder: `policy/` (read-only in its container) and `reports/`.
pub fn proxy_dir(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join("sandbox-proxy")
}

pub fn policy_dir(config: &Config) -> PathBuf {
    proxy_dir(config).join("policy")
}

pub fn reports_dir(config: &Config) -> PathBuf {
    proxy_dir(config).join("reports")
}

pub const POLICY_FILE: &str = "sites.json";
pub const REPORTS_FILE: &str = "sends.jsonl";

pub fn load(config: &Config) -> Store {
    std::fs::read_to_string(store_path(config)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub(crate) fn write_private(path: &Path, body: &[u8], mode: u32) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // its own name for each process: an update starts the bridge and `browser add --all` at once
    let tmp = path.with_extension(format!("{}.part", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut out = std::fs::OpenOptions::new().write(true).create_new(true).mode(mode).open(&tmp)?;
    out.write_all(body)?;
    drop(out);
    std::fs::rename(&tmp, path)
}

/// The proxy's view: per agent, its token's SHA-256 and its phone exit's sites; the connectors' own entries (their
/// approved hosts only); the limits; the browsers' and the sandboxes' addresses (nothing secret).
pub fn policy_of(config: &Config, store: &Store) -> Value {
    let mut agents = Dict::new();
    for (name, entry) in &store.agents {
        if entry.token.is_empty() {
            continue;
        }
        let mut item = json!({"key": crate::agent_tools::digest(&entry.token), "hosts": []});
        // the sites its browsing sends through its person's phone (phone_exit: live sessions, « Toujours » sites)
        let phone = crate::phone_exit::store::routes_for(config, name);
        if !phone.is_empty() {
            item["phone"] = json!(phone);
        }
        agents.insert(name.clone(), item);
    }
    // the connectors the person approved (connectors.rs): their own credentials, their sites only
    for (name, item) in crate::connectors::proxy_identities(config) {
        agents.insert(name, item);
    }
    let browsers: serde_json::Map<String, Value> = crate::send_guard::browsers_map(config)
        .into_iter()
        .filter(|(_, agent)| agent.as_str().is_some_and(|a| agents.contains_key(a)))
        .collect();
    // each sandbox by its address (podman's, never what it says): its agent's entry, never a connector's
    let sandboxes: serde_json::Map<String, Value> = sandbox_addresses(config)
        .into_iter()
        .filter(|(_, agent)| store.agents.get(agent).is_some_and(|a| !a.token.is_empty()))
        .map(|(address, agent)| (address, json!(agent)))
        .collect();
    json!({"agents": agents, "browsers": browsers, "sandboxes": sandboxes, "limits": crate::send_guard::limits(config)})
}

/// The proxy's file written again when it changed (the proxy reads it again then).
pub fn write_policy(config: &Config, store: &Store) -> std::io::Result<()> {
    let dir = policy_dir(config);
    std::fs::create_dir_all(&dir)?;
    py::chmod(&proxy_dir(config).to_string_lossy(), 0o700)?;
    std::fs::create_dir_all(reports_dir(config))?;
    let body = format!("{}\n", policy_of(config, store));
    let file = dir.join(POLICY_FILE);
    if std::fs::read_to_string(&file).is_ok_and(|known| known == body) {
        return Ok(());
    }
    write_private(&file, body.as_bytes(), 0o600)
}

/// A change to the store, saved with the proxy's file.
pub fn change<T>(config: &Config, f: impl FnOnce(&mut Store) -> T) -> std::io::Result<T> {
    let _held = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = load(config);
    let out = f(&mut store);
    let body = serde_json::to_vec_pretty(&store).map_err(std::io::Error::other)?;
    write_private(&store_path(config), &body, 0o600)?;
    write_policy(config, &store)?;
    Ok(out)
}

// --- hosts ---------------------------------------------------------------------------------------------------------

/// A host as the person or the agent gave it (`https://data.gouv.fr/fr/`, `Data.Gouv.FR`) made plain; `*.domain`
/// only when `wildcard`. Err: why not, in plain words.
pub fn clean_host(raw: &str, wildcard: bool) -> Result<String, String> {
    let mut host = raw.trim().to_lowercase();
    for scheme in ["https://", "http://"] {
        if let Some(rest) = host.strip_prefix(scheme) {
            host = rest.to_string();
        }
    }
    let host = host.split(['/', '?', '#']).next().unwrap_or("").to_string();
    let host = host.rsplit_once('@').map(|(_, h)| h.to_string()).unwrap_or(host);
    let host = match host.rsplit_once(':') {
        Some((h, port)) if port.chars().all(|c| c.is_ascii_digit()) => h.to_string(),
        _ => host,
    };
    let host = host.trim_end_matches('.').to_string();
    if host.is_empty() {
        return Err("give a site's name, like data.gouv.fr".into());
    }
    let (star, base) = match host.strip_prefix("*.") {
        Some(base) => (true, base.to_string()),
        None => (false, host.clone()),
    };
    if star && !wildcard {
        return Err("give one site's exact name (no *)".into());
    }
    if base.len() > 253 || base.contains('*') {
        return Err("not a site's name".into());
    }
    let labels: Vec<&str> = base.split('.').collect();
    if labels.len() < 2 {
        return Err("not a site's name (like data.gouv.fr)".into());
    }
    for label in &labels {
        let ok = !label.is_empty()
            && label.len() <= 63
            && label.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            && !label.starts_with('-')
            && !label.ends_with('-');
        if !ok {
            return Err("not a site's name (letters, digits and dashes only)".into());
        }
    }
    let last = labels[labels.len() - 1];
    if !(last.chars().all(|c| c.is_ascii_lowercase()) || last.starts_with("xn--")) {
        return Err("an address, not a site's name: only names are allowed".into());
    }
    if LOCAL_SUFFIXES.contains(&last) || base == "home.arpa" {
        return Err("a name of this machine or its network: never allowed".into());
    }
    if star {
        let two_level_open = labels.len() == 2 && OPEN_SECOND_LEVELS.contains(&labels[0]);
        if SHARED_HOSTING.iter().any(|s| base == *s || base.ends_with(&format!(".{s}"))) || two_level_open {
            return Err(format!("*.{base} would open sites anybody can make: give the exact names instead"));
        }
    }
    Ok(host)
}

/// The registries every sandbox reaches (and sends to without counting).
pub fn registries(config: &Config) -> Vec<String> {
    config.sandbox.registries.clone()
}

// --- an agent's token ----------------------------------------------------------------------------------------------

/// The proxy's file in step with the store (at each start, before the proxy).
pub fn ensure_policy(config: &Config) -> std::io::Result<()> {
    let _held = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    write_policy(config, &load(config))
}

/// An agent whose sandbox or browser goes through the proxy needs an entry (the proxy knows them by their address): its token made the first time, never handed out (22/11: not in the
/// sandbox's proxy variables any more), the proxy's file written.
pub fn ensure_agent(config: &Config, agent: &str) -> std::io::Result<()> {
    if load(config).agents.get(agent).is_some_and(|a| !a.token.is_empty()) {
        return ensure_policy(config);
    }
    change(config, |store| {
        let entry = store.agents.entry(agent.to_string()).or_default();
        if entry.token.is_empty() {
            entry.token = py::token_urlsafe(24);
        }
    })
}

// --- the sandboxes' addresses (22/11, enquete-antibot) -------------------------------------------------------------

/// Each running sandbox container's address on the sandboxes' network → its agent, as podman last said, by data
/// folder (in memory; read back from the proxy's file at start, so a bridge restart doesn't forget them).
static SANDBOXES: LazyLock<Mutex<HashMap<String, BTreeMap<String, String>>>> = LazyLock::new(Default::default);

/// `podman inspect`'s template: a container's agent (Hermes labels its sandboxes with their profile, `hermes-profile`,
/// tools/environments/docker.py) and its address on the sandboxes' network.
pub const INSPECT_FORMAT: &str = "{{index .Config.Labels \"hermes-profile\"}} \
{{with index .NetworkSettings.Networks \"bipagents-sandbox\"}}{{.IPAddress}}{{end}}";

/// The sandboxes' addresses known now (address → agent).
pub fn sandbox_addresses(config: &Config) -> BTreeMap<String, String> {
    let mut all = SANDBOXES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(known) = all.get(&config.data_dir()) {
        return known.clone();
    }
    let kept: BTreeMap<String, String> = std::fs::read_to_string(policy_dir(config).join(POLICY_FILE))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|p| p.get("sandboxes").and_then(Value::as_object).cloned())
        .map(|m| m.into_iter().filter_map(|(k, v)| v.as_str().map(|a| (k, a.to_string()))).collect())
        .unwrap_or_default();
    all.insert(config.data_dir().to_string(), kept.clone());
    kept
}

/// The sandboxes' addresses as podman says them now; true when they changed.
pub fn set_sandboxes(config: &Config, found: BTreeMap<String, String>) -> bool {
    let before = sandbox_addresses(config);
    if before == found {
        return false;
    }
    SANDBOXES.lock().unwrap_or_else(|e| e.into_inner()).insert(config.data_dir().to_string(), found);
    true
}

/// `podman inspect`'s lines (« <agent> <address> ») → address → agent: an agent `known` here, an address literal;
/// an address claimed by two agents (never seen: podman gives each container its own) is left out.
pub fn parse_sandboxes(out: &str, known: impl Fn(&str) -> bool) -> BTreeMap<String, String> {
    let mut found: BTreeMap<String, String> = BTreeMap::new();
    let mut twice: Vec<String> = Vec::new();
    for line in out.lines() {
        let mut words = line.split_whitespace();
        let (Some(agent), Some(address), None) = (words.next(), words.next(), words.next()) else { continue };
        if !known(agent) || address.parse::<std::net::IpAddr>().is_err() {
            continue;
        }
        match found.get(address) {
            Some(other) if other != agent => twice.push(address.to_string()),
            _ => {
                found.insert(address.to_string(), agent.to_string());
            }
        }
    }
    for address in twice {
        found.remove(&address);
    }
    found
}

/// The command that makes podman's user namespace again when `error` says the bridge can't (test of 1/12, G7): its
/// service keeps NoNewPrivileges, so its rootless podman can't run the setuid newuidmap; the service's pre-start
/// (`ExecStartPre=+…`, installer/bipinstall/stack.py) makes the namespace before it starts. Gone since (`podman system
/// migrate`, an OOM), it is made again the same way: a transient service of the person's systemd, outside the
/// bridge's (`systemd-run --user`, no scope), running only `podman unshare true`. None when the error is another one,
/// or the bridge isn't a service (`under_service`: run by hand, its podman needs no help).
pub fn namespace_again(
    podman: &str,
    error: &str,
    under_service: bool,
    systemd_run: Option<String>,
) -> Option<Vec<String>> {
    let refused = error.contains("newuidmap") || error.contains("resetting the pause process");
    let systemd_run = systemd_run.filter(|_| refused && under_service)?;
    Some(
        [systemd_run.as_str(), "--user", "--quiet", "--collect", "--wait", podman, "unshare", "true"]
            .map(String::from)
            .into(),
    )
}

/// The sandboxes' addresses asked of podman (Hermes' running containers on the sandboxes' network) and the proxy's
/// file written when they changed. A podman that fails keeps the last ones. Returns whether they changed.
pub async fn refresh_sandboxes(config: &Config, run: &crate::agents_admin::Run) -> bool {
    let Some(podman) = crate::sandbox::engine(config) else { return false };
    let none = BTreeMap::new();
    let network = format!("network={}", crate::sandbox::NETWORK);
    let mut list = vec![podman.clone()];
    list.extend(["ps", "-q", "--filter", "label=hermes-agent=1", "--filter", network.as_str()].map(String::from));
    let listed = run(list, none.clone()).await;
    let ids: Vec<String> = match listed {
        Ok(out) => out.split_whitespace().map(str::to_string).collect(),
        Err(exc) => {
            tracing::warn!(target: "bipbridge::sandbox", error = %crate::agents_admin::tail(&exc.to_string(), 200), "sandboxes' addresses not read (the last ones kept)");
            let again = namespace_again(
                &podman,
                &exc.to_string(),
                std::env::var_os("INVOCATION_ID").is_some(),
                crate::browsers::pyx::which("systemd-run"),
            );
            if let Some(command) = again {
                let made = run(command, none).await;
                tracing::info!(target: "bipbridge::sandbox", ok = made.is_ok(), "podman's user namespace made again outside the bridge's service");
            }
            return false;
        }
    };
    let found = if ids.is_empty() {
        BTreeMap::new()
    } else {
        let mut command = vec![podman, "inspect".into(), "--type".into(), "container".into(), "--format".into(), INSPECT_FORMAT.into()];
        command.extend(ids);
        match run(command, none).await {
            Ok(out) => parse_sandboxes(&out, |name| config.agents.contains_key(name)),
            Err(exc) => {
                // a container gone between the two: read again at the next look
                tracing::info!(target: "bipbridge::sandbox", error = %crate::agents_admin::tail(&exc.to_string(), 200), "sandboxes' addresses not read this time");
                return false;
            }
        }
    };
    if !set_sandboxes(config, found.clone()) {
        return false;
    }
    let shown: Vec<String> = found.iter().map(|(a, n)| format!("{n}={a}")).collect();
    tracing::info!(target: "bipbridge::sandbox", sandboxes = %shown.join(" "), "sandboxes known to the proxy by their address");
    let c = config.clone();
    match tokio::task::spawn_blocking(move || ensure_policy(&c)).await {
        Ok(Ok(())) => true,
        _ => {
            tracing::warn!(target: "bipbridge::sandbox", "the proxy's file not written with the sandboxes' addresses");
            true
        }
    }
}

/// podman's `events` for the sandboxes' containers: each start, death or removal.
pub fn events_command(podman: &str) -> Vec<String> {
    [podman, "events", "--format", "{{.Status}}", "--filter", "type=container", "--filter", "label=hermes-agent=1",
     "--filter", "event=start", "--filter", "event=died", "--filter", "event=remove"]
        .iter()
        .map(|a| a.to_string())
        .collect()
}

/// The sandboxes' addresses read again at once when one of their containers starts, dies or goes (review 1 R5: a
/// freed address stayed its old agent's until the next look, 15 s), from podman's events; podman ending them (no
/// events log, a restart): followed again a minute later. The 15-s look and the proxy's « who » stay behind it.
pub async fn follow_sandbox_events(state: AppState) {
    use tokio::io::AsyncBufReadExt;
    let run = crate::agents_admin::default_run();
    loop {
        let config = state.config();
        let Some(podman) = crate::sandbox::engine(&config) else {
            tokio::time::sleep(Duration::from_secs(600)).await;
            continue;
        };
        let command = events_command(&podman);
        let child = tokio::process::Command::new(&command[0])
            .args(&command[1..])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn();
        match child {
            Ok(mut child) => {
                if let Some(stdout) = child.stdout.take() {
                    let mut lines = tokio::io::BufReader::new(stdout).lines();
                    while let Ok(Some(_)) = lines.next_line().await {
                        refresh_sandboxes(&state.config(), &run).await;
                    }
                }
                let _ = child.kill().await;
            }
            Err(exc) => tracing::info!(target: "bipbridge::sandbox", error = %exc, "podman's events not followed"),
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

/// A deleted agent: its token goes.
pub fn forget(config: &Config, agent: &str) {
    if !load(config).agents.contains_key(agent) {
        return;
    }
    let _ = change(config, |store| {
        store.agents.remove(agent);
    });
}

// --- the proxy's reports -------------------------------------------------------------------------------------------

/// What the proxy wrote since the last call (the sandbox addresses it doesn't know yet, each once), the file emptied.
/// Lines of an older proxy (the sends it cut, before 09/12) are dropped.
pub fn take_who(config: &Config) -> Vec<String> {
    let file = reports_dir(config).join(REPORTS_FILE);
    let Ok(meta) = file.symlink_metadata() else { return Vec::new() };
    let taking = reports_dir(config).join(format!("{REPORTS_FILE}.taking"));
    if !meta.is_file() || std::fs::rename(&file, &taking).is_err() {
        let _ = std::fs::remove_file(&file);
        return Vec::new();
    }
    let body = match crate::sandbox::open_plain(&taking) {
        Ok(f) => {
            use std::io::Read;
            let mut text = String::new();
            let _ = f.take(REPORTS_MAX).read_to_string(&mut text);
            text
        }
        Err(_) => String::new(),
    };
    let _ = std::fs::remove_file(&taking);
    let mut who: Vec<String> = Vec::new();
    for line in body.lines() {
        let Ok(Value::Object(row)) = serde_json::from_str::<Value>(line) else { continue };
        if row.get("kind").and_then(Value::as_str) == Some("who") {
            let address = row.get("address").and_then(Value::as_str).unwrap_or("");
            if address.parse::<std::net::IpAddr>().is_ok() && !who.iter().any(|w| w == address) && who.len() < 100 {
                who.push(address.to_string());
            }
        }
    }
    who
}

/// The proxy's « who » lines answered (each few seconds), the sandboxes looked at again every 15 s, the proxy's file
/// kept in step, and the adopted « link » folders tended.
pub async fn watch(state: AppState) {
    let run = crate::agents_admin::default_run();
    let mut ticks: u64 = 0;
    loop {
        tokio::time::sleep(WATCH_EVERY).await;
        ticks += 1;
        let config = state.config();
        let c = config.clone();
        let who = tokio::task::spawn_blocking(move || take_who(&c)).await.unwrap_or_default();
        // a sandbox the proxy doesn't know yet (its request waits a moment), and every 15 s one gone or come
        if !who.is_empty() || ticks % 5 == 1 {
            refresh_sandboxes(&config, &run).await;
        }
        if ticks.is_multiple_of(10) {
            // a connector approved, a browser started, the limits changed: the proxy's file follows within half a
            // minute (written only when it changed)
            let c = config.clone();
            let _ = tokio::task::spawn_blocking(move || ensure_policy(&c)).await;
        }
        if ticks % 100 == 1 {
            let c = config.clone();
            let _ = tokio::task::spawn_blocking(move || crate::sandbox_adopt::tend_links(&c)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn podman_s_namespace_is_made_again_outside_the_bridge_s_service_only_when_refused() {
        // what the VM of 1/12 showed once podman's pause process was gone, the bridge's service with NoNewPrivileges
        let refused = concat!(
            "level=error msg=\"running `/usr/bin/newuidmap 1154 0 1001 1 1 165536 65536`: ",
            "newuidmap: write to uid_map failed: Operation not permitted\""
        );
        let run = Some("/usr/bin/systemd-run".to_string());
        assert_eq!(
            namespace_again("/usr/bin/podman", refused, true, run.clone()).unwrap(),
            ["/usr/bin/systemd-run", "--user", "--quiet", "--collect", "--wait", "/usr/bin/podman", "unshare", "true"]
        );
        let reset = "invalid internal status, try resetting the pause process with \"podman system migrate\"";
        assert!(namespace_again("podman", reset, true, run.clone()).is_some());
        assert!(namespace_again("podman", "Error: no such network", true, run.clone()).is_none()); // another error
        assert!(namespace_again("podman", refused, false, run).is_none()); // run by hand: no NoNewPrivileges
        assert!(namespace_again("podman", refused, true, None).is_none()); // no systemd
    }

    fn config() -> (tempfile::TempDir, Config) {
        let dir = tempfile::tempdir().unwrap();
        let config = crate::config::parse_config(
            &json!({"bridge_key": "k".repeat(32), "data_dir": dir.path().to_string_lossy()}),
            None,
        )
        .unwrap();
        (dir, config)
    }

    #[test]
    fn hosts_are_names_of_the_internet() {
        assert_eq!(clean_host("https://Data.Gouv.FR/fr/datasets?x=1", false).unwrap(), "data.gouv.fr");
        assert_eq!(clean_host("api.meteo.fr:443", false).unwrap(), "api.meteo.fr");
        assert_eq!(clean_host("user@x.example.org.", false).unwrap(), "x.example.org");
        for bad in [
            "",
            "localhost",
            "10.0.0.1",
            "[::1]",
            "printer.local",
            "host.containers.internal",
            "nas.lan",
            "x",
            "a_b.fr",
            "-a.fr",
            "router.home.arpa",
            "*.example.org",
        ] {
            assert!(clean_host(bad, false).is_err(), "{bad}");
        }
        assert_eq!(clean_host("*.ouraring.com", true).unwrap(), "*.ouraring.com");
        for bad in ["*.com", "*.co.uk", "*.github.io", "*.x.amazonaws.com", "*.*.fr", "a.*.fr"] {
            assert!(clean_host(bad, true).is_err(), "{bad}");
        }
    }

    fn with_agents(dir: &tempfile::TempDir, mut agents: Value) -> Config {
        for agent in agents.as_object_mut().unwrap().values_mut() {
            agent["hermes_key"] = json!("h".repeat(32));
        }
        crate::config::parse_config(
            &json!({"bridge_key": "k".repeat(32), "data_dir": dir.path().to_string_lossy(), "agents": agents}),
            None,
        )
        .unwrap()
    }

    /// 22/11 (enquete-antibot): a sandbox is known by its address on the sandboxes' network, as podman says it, never
    /// by credentials in its environment. Hermes labels its containers with their profile (`hermes-profile`); an
    /// address of an agent this place doesn't serve, a malformed line, or one address claimed twice: left out.
    #[test]
    fn the_sandboxes_known_by_their_address() {
        let dir = tempfile::tempdir().unwrap();
        let config = with_agents(
            &dir,
            json!({"vie": {"hermes_url": "http://127.0.0.1:9300"}, "budget": {"hermes_url": "http://127.0.0.1:9301"}}),
        );
        let out = "vie 10.233.80.7\nbudget 10.233.80.9\nstranger 10.233.80.11\nvie\n 10.233.80.12\nvie not-an-ip\n\
                   budget 10.233.80.13\nvie 10.233.80.13\n";
        let found = parse_sandboxes(out, |name| config.agents.contains_key(name));
        assert_eq!(
            found,
            BTreeMap::from([
                ("10.233.80.7".to_string(), "vie".to_string()),
                ("10.233.80.9".to_string(), "budget".to_string())
            ])
        );
        // in the proxy's file, for the agents it has an entry for (never a connector's)
        ensure_agent(&config, "vie").unwrap();
        set_sandboxes(&config, found);
        let policy = policy_of(&config, &load(&config));
        assert_eq!(policy["sandboxes"], json!({"10.233.80.7": "vie"}));
        // a bridge started again reads them back from the proxy's file until podman answers
        write_policy(&config, &load(&config)).unwrap();
        SANDBOXES.lock().unwrap().remove(&config.data_dir());
        assert_eq!(sandbox_addresses(&config).get("10.233.80.7").map(String::as_str), Some("vie"));
        let token = load(&config).agents["vie"].token.clone();
        assert!(!policy.to_string().contains(&token));
    }

    /// The proxy asks who an address is (`{"kind": "who"}` lines): taken once; the sends an older proxy cut (before
    /// 09/12) are dropped, never a card.
    #[test]
    fn the_proxys_who_lines_are_taken_and_old_sends_dropped() {
        let (_dir, config) = config();
        std::fs::create_dir_all(reports_dir(&config)).unwrap();
        std::fs::write(
            reports_dir(&config).join(REPORTS_FILE),
            "{\"kind\": \"who\", \"address\": \"10.233.80.7\", \"at\": 1}\n\
             {\"kind\": \"send\", \"agent\": \"vie\", \"host\": \"x.example.org\", \"bytes\": 70000}\n\
             {\"kind\": \"who\", \"address\": \"10.233.80.7\", \"at\": 2}\n",
        )
        .unwrap();
        assert_eq!(take_who(&config), vec!["10.233.80.7".to_string()]);
        assert!(take_who(&config).is_empty());
    }

    /// 09/12: the store of before (validated sites, refusals, cards waiting) is read, its token kept, the rest dropped:
    /// the proxy's file lists no site for an agent, only its connectors' entries their own.
    #[test]
    fn the_old_lists_and_cards_are_dropped() {
        let (_dir, config) = config();
        std::fs::write(
            store_path(&config),
            json!({"agents": {"vie": {"token": "t", "sites": [{"host": "api.meteo.fr", "at": "x", "by": "person"}],
                                      "refused_always": {"evil.example": 1.0}, "reset": 5.0}},
                   "pending": [{"id": "p", "agent": "vie", "host": "a.fr", "via": "proxy", "at": 1.0}]})
            .to_string(),
        )
        .unwrap();
        ensure_policy(&config).unwrap();
        let policy = policy_of(&config, &load(&config));
        assert_eq!(policy["agents"]["vie"]["hosts"], json!([]));
        assert!(policy["agents"]["vie"].get("refused_always").is_none());
        change(&config, |_| ()).unwrap();
        let kept = std::fs::read_to_string(store_path(&config)).unwrap();
        assert!(
            !kept.contains("api.meteo.fr") && !kept.contains("pending") && kept.contains("\"token\": \"t\""),
            "{kept}"
        );
    }
}
