//! Each agent's sandbox, isolated (owner decision 2026-10-22): no folder of this machine inside it, and no internet
//! but the official package registries. Hermes then runs the agent's harmless work there (`python -c`, a heredoc,
//! `execute_code`, `pip install`) without asking the person each time.
//!
//! Hermes' rule (tools/approval.py `_should_skip_container_guards`, tools/terminal_tool.py `_docker_has_host_access`,
//! at the commit the installer pins): a `docker` sandbox skips the approval prompts unless one of its
//! `terminal.docker_volumes` starts with `/`, `~`, `./`, `../` or a drive letter (a host path, read-only or not), or
//! `docker_mount_cwd_to_workspace` mounts the working folder. A named volume (`name:/path`) does not count. Inside an
//! isolated sandbox only the person's own `approvals.deny` rules still apply (not even Hermes' hardline blocks): what
//! stands between the agent and harm is the sandbox itself, hence no host folder and no open internet.
//!
//! What the bridge sets up, for an agent whose tools run in Hermes' docker sandbox on this machine (podman):
//!
//! - **the files the person sends it**: still stored in its uploads folder (backups, retention, the « Fichiers »
//!   list unchanged), and copied into a named volume of its own, `bipagents-files-<agent>`, mounted read-only at
//!   `/fichiers`: the same paths as before (`/fichiers/2026-10/…`). The copy follows the folder: a new file, a file
//!   removed after the time the person chose.
//! - **shared folders** (`shares.rs`: what an agent shares, what it may read): podman volumes too,
//!   `bipagents-share-<agent>`, mounted read-write at `/partage` in the source's sandbox and read-only at
//!   `/lecture/<agent>` in the sandboxes of the readers the person linked (2026-10-23: from 2026-10-22 they were not
//!   mounted at all, and a routine sharing at night had nobody to approve its writes). The same folders through the
//!   tools of a second MCP entry, `bipagents_files` (trust « untrusted »: Hermes asks the person before a tool not
//!   marked read-only): `shared_files_list`, `shared_files_get` (copies a file into `/fichiers/partages/<agent>/…`),
//!   `shared_files_write` (from `/envoi`, a second named volume it writes in, or a short text; into its own shared
//!   folder only, with a replacement check at the endpoint), `shared_files_delete` (asked by the MCP gate).
//!   The links' permissions are checked at each call. Every file of these folders is reached through folder
//!   descriptors, one name at a time and never through a link (beneath.rs; security audit 2026-10-27, H1): the
//!   sandbox writes in them and can swap a folder for a link at any moment.
//! - **the network**: the sandbox joins `bipagents-sandbox`, a podman network without a route out (`--internal`), with
//!   no DNS server. Its only way out is a small proxy (`bipagents-egress`, `egress/src/main.rs`, in the
//!   sandbox image), on that network and the ordinary one. Known agents reach public HTTPS sites; anonymous
//!   clients reach the package registries only. The relay enforces the blocklists and usage limits without
//!   decrypting TLS. pip, npm, uv, cargo, go and apt find it through the usual proxy variables,
//!   `http://10.233.80.2:3128`, with no credentials in them (22/11, enquete-antibot: until then they carried the
//!   agent's own, which its commands and scripts could read and copy): the proxy knows each sandbox by its address on
//!   that network (podman's, `sandbox_sites::refresh_sandboxes`), which a sandbox can't change (Hermes drops every
//!   capability but a few file ones; the person's own `--privileged`, `--cap-add` of a network capability, `--ip`,
//!   `--mac-address` or `--network` are taken out of an isolated sandbox's arguments, `identity_unsafe`). When that
//!   can't be set up, the sandbox gets no network at all (`docker_network: false`), never the open internet, and the
//!   log says why; it is tried again every 30 seconds.
//!
//! Linux with podman only (`[sandbox] isolate = "auto"`): a podman volume is then a folder this account writes in. On
//! macOS (podman in a VM, or no sandbox at all: the installer turns the disk tools off there) and with docker, the
//! sandboxes keep mounting the folders as before (`agents_admin::mount_uploads`, `shares::apply`), and Hermes keeps
//! asking.
//!
//! Stepping back (`isolate = "off"`, or podman gone): at start, each sandbox the bridge had isolated gets back what it
//! had before (`revert`): its uploads folder mounted, its shared folders mounted from this machine's folders (each
//! volume's content copied back there first, `shares::revert_volumes`), and the bridge's network, proxy variables,
//! `docker_network: false` and volumes taken out of its settings; the registries' proxy is stopped. The volumes
//! themselves stay (turning isolation on again finds them).
//!
//! `<data>/sandbox.json` keeps each agent's volumes and the network's state; each change is logged
//! (`bipbridge::sandbox`), and `bipbridge sandbox` applies it all and prints it.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::post;
use axum::Router;
use serde_json::{json, Value};

use crate::agents_admin::Run;
use crate::app::AppState;
use crate::config::{AgentConfig, Config, SharedConfig};
use crate::tools_knowledge::tool_text;
use crate::web::ApiResult;
use crate::{beneath, py, shares, Dict};

/// The registries a sandbox reaches by default: Python, JavaScript, Rust, Go packages, Debian's. Only hosts that serve
/// packages: PyPI takes uploads on upload.pypi.org and crates.io's API publishes, so neither is listed, and RubyGems
/// (installs and pushes on one host) is left out; npm's registry does both, a risk accepted (2026-10-22: the agent's
/// visible browser is an easier way out anyway).
pub const REGISTRIES: [&str; 10] = [
    "pypi.org",
    "files.pythonhosted.org",
    "registry.npmjs.org",
    "registry.yarnpkg.com",
    "index.crates.io",
    "static.crates.io",
    "proxy.golang.org",
    "sum.golang.org",
    "deb.debian.org",
    "security.debian.org",
];
pub const NETWORK: &str = "bipagents-sandbox";
/// The connectors' own network (connectors_run.rs): no route out either, and on it the proxy is strict — only a
/// connector's own credentials, only its approved sites, never the registries (`BIP_STRICT`).
pub const CONNECTOR_NETWORK: &str = "bipagents-connectors";
pub const PROXY: &str = "bipagents-egress";
pub const PROXY_PORT: u16 = 3128;

/// `10.233.80.0/24` → `10.233.81.0/24`: the connectors' network, next to the sandboxes'.
pub fn connector_subnet(subnet: &str) -> Option<String> {
    proxy_ip(subnet)?;
    let parts: Vec<u8> = subnet.split('/').next()?.split('.').map(|p| p.parse::<u8>()).collect::<Result<_, _>>().ok()?;
    let third = parts[2].checked_add(1)?;
    Some(format!("{}.{}.{third}.0/24", parts[0], parts[1]))
}

/// The proxy's address on the connectors' network.
pub fn connector_proxy_ip(subnet: &str) -> Option<String> {
    proxy_ip(&connector_subnet(subnet)?)
}
/// Hermes' default sandbox image (hermes_cli/config_defaults.py), with its registry (podman won't guess in a service).
pub const DEFAULT_IMAGE: &str = "docker.io/nousresearch/hermes-sandbox:desktop";
/// Hermes' sandbox with the styled documents skills' Python libraries (sandbox/Containerfile, style_skills.rs), as the
/// servers keep it (installer/bipinstall/shared_images.py).
pub const AGENT_IMAGE: &str = "localhost/bipagents-sandbox:latest";

/// The `terminal.docker_image` an isolated agent's profile should get, when it changes: ours when the machine has it
/// and the profile still runs Hermes' default (unset or named), Hermes' default again when ours is gone. An image the
/// person chose is left alone. None: nothing to change.
pub fn wanted_image(current: Option<&str>, ours_present: bool) -> Option<&'static str> {
    let current = current.map(str::trim).unwrap_or("");
    let hermes_default =
        current.is_empty() || current == DEFAULT_IMAGE || DEFAULT_IMAGE.strip_prefix("docker.io/") == Some(current);
    if hermes_default && ours_present {
        Some(AGENT_IMAGE)
    } else if current == AGENT_IMAGE && !ours_present {
        Some(DEFAULT_IMAGE)
    } else {
        None
    }
}
/// Where the agent finds the files it was sent, and the shared files it fetched (read-only).
pub const RECEIVED: &str = crate::files::SANDBOX_UPLOADS;
/// Where it puts a file to share (its own, read-write).
pub const OUTBOX: &str = "/envoi";
/// Where the bridge itself puts files given or received. Any other folder mounted in a sandbox is the person's.
pub(crate) const MANAGED: [&str; 4] = ["/partage", "/lecture", RECEIVED, OUTBOX];
/// Under RECEIVED: the copies of shared files.
pub const COPIES: &str = "partages";
/// The MCP entry of the file tools, and where the bridge serves them.
pub const SERVER_NAME: &str = "bipagents_files";
pub const PATH: &str = "/v1/agent-tools/files";
/// The largest text `shared_files_write` takes as `content`.
pub const MAX_CONTENT: usize = 1024 * 1024;
const MAX_LISTED: usize = 400;
const NETWORK_CHECK: Duration = Duration::from_secs(30);
const SANDBOX_DIR_MODE: u32 = 0o755;
const SANDBOX_FILE_MODE: u32 = 0o644;

/// The sandbox's container arguments the bridge owns (`terminal.docker_extra_args`): its network, no DNS server
/// (names are resolved by the proxy; nothing leaks through DNS queries), and on a shared server its share of the
/// processors (`--cpus`, send_guard.rs).
pub fn own_args(config: &Config) -> Vec<String> {
    let mut out = vec![format!("--network={NETWORK}"), "--dns=127.0.0.1".to_string()];
    if let Some(cpus) = crate::send_guard::cpus(config) {
        out.push(format!("--cpus={cpus}"));
    }
    out
}

/// One of the arguments the bridge owns (an earlier `--cpus` included, while the bridge sets one; the box of the
/// agent's commands, command_box.rs).
fn owned_arg(config: &Config, arg: &str) -> bool {
    shares::is_holder_arg(arg)
        || own_args(config).iter().any(|a| a == arg)
        || (arg.starts_with("--cpus=") && crate::send_guard::cpus(config).is_some())
        || crate::command_box::owned(config, arg)
}

/// The proxy variables the bridge owns (`terminal.docker_env`).
pub const PROXY_ENV: [&str; 8] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "http_proxy",
    "https_proxy",
    "NO_PROXY",
    "no_proxy",
    "npm_config_proxy",
    "npm_config_https_proxy",
];

/// The relay's program in its container: the policy folder's, mounted there read-only.
const RELAY_PATH: &str = "/bip/policy/bip-egress";

// Even macOS releases carry a static Linux program for Podman's VM.
// Local workspace builds use the sibling binary. Stage it before replacing a live proxy.
fn install_relay(config: &Config) -> std::io::Result<()> {
    #[cfg(embedded_egress)]
    let binary: &[u8] = include_bytes!(env!("BIP_EGRESS_BINARY"));
    #[cfg(all(not(embedded_egress), test))]
    let binary: &[u8] = b"unit test relay";
    #[cfg(not(any(embedded_egress, test)))]
    let binary = &std::fs::read(std::env::current_exe()?.with_file_name("bip-egress"))?[..];
    if !cfg!(test) && !binary.starts_with(b"\x7fELF") {
        return Err(std::io::Error::other("bip-egress must be built for Linux"));
    }
    let path = crate::sandbox_sites::policy_dir(config).join("bip-egress");
    if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o777 == 0o700)
        && std::fs::read(&path).is_ok_and(|b| b == binary)
    {
        return Ok(());
    }
    crate::sandbox_sites::write_private(&path, binary, 0o700)
}

/// The tools' skill for an agent that shares or reads (`skills/shared-data/SKILL.tools.md`, embedded).
pub fn skill() -> &'static str {
    crate::assets::text(&crate::assets::SKILLS, "shared-data/SKILL.tools.md").unwrap_or("")
}

/// `10.233.80.0/24` → `10.233.80.2`: the proxy's address on the sandboxes' network.
pub fn proxy_ip(subnet: &str) -> Option<String> {
    let (network, bits) = subnet.trim().split_once('/')?;
    if bits != "24" {
        return None;
    }
    let parts: Vec<u8> = network.split('.').map(|p| p.parse::<u8>()).collect::<Result<_, _>>().ok()?;
    if parts.len() != 4 || parts[3] != 0 {
        return None;
    }
    Some(format!("{}.{}.{}.2", parts[0], parts[1], parts[2]))
}

/// Where this machine's resolvers are written: the usual file, then systemd-resolved's list of the real ones when the
/// usual file only names its local stub (Fedora, Ubuntu: `127.0.0.53`).
pub const RESOLV_CONFS: [&str; 2] = ["/etc/resolv.conf", "/run/systemd/resolve/resolv.conf"];

/// The name servers the proxy asks (`--dns`), from the first file that names one reachable from a container: never a
/// loopback stub, nor a link-local address bound to an interface (`fe80::1%eth0`). Without them podman would give the
/// proxy only the sandboxes' network's own resolver, which never answers for the internet on an internal network
/// (seen on aibox 2026-10-28: every site « name not found », the registries included).
pub fn nameservers(files: &[&str]) -> Vec<String> {
    for file in files {
        let Ok(text) = std::fs::read_to_string(file) else { continue };
        let found: Vec<String> = text
            .lines()
            .filter_map(|line| line.trim().strip_prefix("nameserver"))
            .map(|rest| rest.trim().to_string())
            .filter(|ns| {
                !ns.contains('%')
                    && ns.parse::<std::net::IpAddr>().is_ok_and(|ip| !ip.is_loopback() && !ip.is_unspecified())
            })
            .collect();
        if !found.is_empty() {
            return found;
        }
    }
    Vec::new()
}

pub fn files_volume(agent: &str) -> String {
    format!("bipagents-files-{agent}")
}

pub fn outbox_volume(agent: &str) -> String {
    format!("bipagents-envoi-{agent}")
}

/// podman, when this install isolates the sandboxes (`[sandbox] isolate`).
pub fn engine(config: &Config) -> Option<String> {
    let wanted = match config.sandbox.isolate.as_str() {
        "off" => false,
        "on" => true,
        _ => crate::browsers::system() == "Linux" && config.browser.runtime != "docker",
    };
    if !wanted {
        return None;
    }
    crate::browsers::pyx::which("podman")
}

/// Where the kernel says whether SELinux enforces (`1`): Fedora, RHEL, aibox.
const SELINUX_ENFORCE: &str = "/sys/fs/selinux/enforce";
/// The label a folder every container may write in carries (what podman's `:z` sets).
const CONTAINER_LABEL: &str = "container_file_t";

/// Hermes' own folders of an agent's sandbox, `<profile>/sandboxes` (its `/workspace` and `/root`, bind-mounted from
/// there without a label: tools/environments/docker.py, `container_persistent`), made the containers' where SELinux
/// enforces. Without it the sandbox can't write its own /workspace (« bash: …/workspace/.hermes-tmp.19: Permission
/// denied », lab on aibox 11/11, the same podman as Alex's place). The folder itself and what is in it, once:
/// what Hermes makes in it afterwards takes its label. Never fails the start: a refusal is logged. Nothing at all
/// (no folder made, no command run) where SELinux doesn't enforce: Debian, Ubuntu, macOS, a permissive host.
pub async fn label_hermes_folders(profile: &Path, run: &Run) {
    if enforcing(Path::new(SELINUX_ENFORCE)) {
        label_for_containers(&profile.join("sandboxes"), run).await;
    }
}

/// Whether the kernel's file says SELinux enforces (`1`); a missing file (no SELinux) or `0` (permissive): no.
fn enforcing(file: &Path) -> bool {
    std::fs::read_to_string(file).map(|t| t.trim() == "1").unwrap_or(false)
}

async fn label_for_containers(dir: &Path, run: &Run) {
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let shown = dir.to_string_lossy().into_owned();
    let label = run(args(&["stat", "-c", "%C", &shown]), BTreeMap::new()).await.unwrap_or_default();
    if label.contains(&format!(":{CONTAINER_LABEL}:")) {
        return;
    }
    match run(args(&["chcon", "-R", "-t", CONTAINER_LABEL, &shown]), BTreeMap::new()).await {
        Ok(_) => tracing::info!(target: "bipbridge::sandbox", folder = %shown, before = %label.trim(),
            "the sandbox's own folders labelled for its containers (SELinux): its /workspace writable"),
        Err(exc) => tracing::warn!(target: "bipbridge::sandbox", folder = %shown, error = %format!("{exc:#}"),
            "the sandbox's own folders not labelled: its /workspace stays read-only under SELinux"),
    }
}

/// Whether the bridge isolates this agent's sandbox: an agent it manages, whose tools run in Hermes' docker sandbox,
/// on an install that isolates. Agents set up by hand (`shares = "external"`) keep their own mounts.
pub fn isolates(config: &Config, agent: &AgentConfig) -> bool {
    if agent.shares == "external" || engine(config).is_none() {
        return false;
    }
    let Some(folder) = shares::profile_dir(config, agent) else { return false };
    folder.is_dir()
        && shares::terminal_backend(&folder).as_deref() == Some("docker")
        && !desktop_in_sandbox(config, &folder)
}

// --- state ---------------------------------------------------------------------------------------------------------

fn state_path(config: &Config) -> PathBuf {
    PathBuf::from(config.data_dir()).join("sandbox.json")
}

pub(crate) fn load_state(config: &Config) -> Dict {
    let Ok(text) = std::fs::read_to_string(state_path(config)) else { return Dict::new() };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(map)) => map,
        _ => Dict::new(),
    }
}

pub(crate) fn save_state(config: &Config, change: impl FnOnce(&mut Dict)) -> std::io::Result<()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _held = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut state = load_state(config);
    change(&mut state);
    let path = state_path(config);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("part");
    std::fs::write(&tmp, format!("{}\n", py::Dumps::new().indent(1).dumps(&Value::Object(state))))?;
    std::fs::rename(&tmp, &path)
}

/// The host folders of an agent's volumes (`files`, `outbox`), once set up.
pub fn volumes_of(config: &Config, agent: &str) -> Option<(PathBuf, PathBuf)> {
    let state = load_state(config);
    let entry = state.get("agents")?.get(agent)?;
    let files = entry.get("files")?.as_str().filter(|s| !s.is_empty())?;
    let outbox = entry.get("outbox")?.as_str().filter(|s| !s.is_empty())?;
    Some((PathBuf::from(files), PathBuf::from(outbox)))
}

fn forget_state(config: &Config, agent: &str) {
    let _ = save_state(config, |state| {
        if let Some(Value::Object(agents)) = state.get_mut("agents") {
            agents.remove(agent);
        }
    });
}

// --- the network ---------------------------------------------------------------------------------------------------

/// The proxy's URL, or why the sandboxes have no network; and when that was found.
#[derive(Default)]
struct NetState {
    cache: Option<(Instant, Result<String, String>)>,
    relay: watch::Budget,
    browsers: watch::Budget,
}

static NET: LazyLock<tokio::sync::Mutex<NetState>> = LazyLock::new(Default::default);

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// The image the proxy runs in: `[sandbox] image`, else the hub's sandbox image, else Hermes' default.
pub(crate) fn proxy_image(config: &Config) -> String {
    if !config.sandbox.image.is_empty() {
        return config.sandbox.image.clone();
    }
    let home = if config.hermes.home.is_empty() {
        py::join(&py::expanduser("~"), ".hermes")
    } else {
        config.hermes.home.clone()
    };
    let hub = shares::profile_config(Path::new(&home));
    match hub.get("terminal").and_then(|t| t.get("docker_image")).and_then(Value::as_str) {
        Some(image) if !image.trim().is_empty() => {
            let image = image.trim();
            // podman refuses a short name in a service: Hermes' own images come from Docker Hub
            if image.starts_with("nousresearch/") || image.starts_with("nikolaik/") {
                format!("docker.io/{image}")
            } else {
                image.to_string()
            }
        }
        _ => DEFAULT_IMAGE.to_string(),
    }
}

/// The proxy's own resolv.conf: this machine's real name servers only.
pub fn proxy_resolv(config: &Config) -> PathBuf {
    crate::sandbox_sites::proxy_dir(config).join("resolv.conf")
}

/// The file's text: at most three servers (the resolver reads no more), a short timeout.
pub fn resolv_text(servers: &[String]) -> String {
    let mut text: String = servers.iter().take(3).map(|ns| format!("nameserver {ns}\n")).collect();
    text.push_str("options timeout:2 attempts:2\n");
    text
}

/// Writes the proxy's resolv.conf from this machine's resolvers, or removes it when none is found (podman's default).
pub fn write_proxy_resolv(config: &Config, files: &[&str]) -> std::io::Result<()> {
    let path = proxy_resolv(config);
    let servers = nameservers(files);
    if servers.is_empty() {
        tracing::warn!(target: "bipbridge::sandbox", "no name server found for the sandboxes' proxy: podman's default");
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, resolv_text(&servers))
}

/// The `podman run` of the registries' proxy (replacing the one before: its allow-list may have changed).
pub fn proxy_command(config: &Config, podman: &str) -> Vec<String> {
    let ip = proxy_ip(&config.sandbox.subnet).unwrap_or_default();
    let strict = connector_proxy_ip(&config.sandbox.subnet).unwrap_or_default();
    let allow = config.sandbox.registries.join(",");
    let mut command = args(&[
        podman,
        "run",
        "-d",
        "--replace",
        "--name",
        PROXY,
        "--restart=always",
        "--network",
        "podman",
        "--network",
        &format!("{NETWORK}:ip={ip}"),
        // the connectors' network (connectors_run.rs): strict there
        "--network",
        &format!("{CONNECTOR_NETWORK}:ip={strict}"),
        "-e",
        &format!("BIP_STRICT={strict}"),
        // the sandboxes, known by their address there (sandbox_sites.rs `sandboxes`), never by credentials
        "-e",
        &format!("BIP_SANDBOXES={ip}"),
        "--cap-drop",
        "ALL",
        "--security-opt",
        "no-new-privileges",
        "--read-only",
        // a ceiling, not a reservation: headroom above the proxy's own bounds (connections, head and tunnel-buffer
        // limits) so a flooding site cannot push it to a kill-and-reset (11/11 review B-3)
        "--memory",
        "256m",
        "--pids-limit",
        "64",
        "--label",
        "bipagents.role=egress",
        "-e",
        &format!("BIP_ALLOW={allow}"),
        "-e",
        &format!("BIP_PORT={PROXY_PORT}"),
        // the agents' sites (sandbox_sites.rs): read-only here; and where it reports what it refused. Root of the
        // rootless container: this account, which owns both folders (no capability needed).
        "--user",
        "0:0",
        "-v",
        &format!("{}:/bip/policy:ro,z", crate::sandbox_sites::policy_dir(config).display()),
        "-v",
        &format!("{}:/bip/reports:z", crate::sandbox_sites::reports_dir(config).display()),
        "-e",
        &format!("BIP_POLICY=/bip/policy/{}", crate::sandbox_sites::POLICY_FILE),
        "-e",
        &format!("BIP_REPORTS=/bip/reports/{}", crate::sandbox_sites::REPORTS_FILE),
        "-e",
        &format!("BIP_USAGE=/bip/reports/{}", crate::send_guard::USAGE_FILE),
        // the offer's piracy/tracker list (send_guard.rs), when the bridge keeps one
        "-e",
        &format!("BIP_BLOCKLIST=/bip/policy/{}", crate::send_guard::BLOCKLIST_FILE),
        // the public phishing and scam lists' digests (send_check.rs), on every install
        "-e",
        &format!("BIP_DANGER=/bip/policy/{}", crate::send_check::DANGER_FILE),
    ]);
    // the agents' visible browsers (send_guard.rs): known by their address on their own network
    if let (true, Some(browsers)) =
        (crate::send_guard::browser_routed(config), crate::send_guard::browser_proxy_ip(&config.sandbox.subnet))
    {
        command.extend(args(&[
            "--network",
            &format!("{}:ip={browsers}", crate::send_guard::BROWSER_NETWORK),
            "-e",
            &format!("BIP_BROWSERS={browsers}"),
        ]));
    }
    // the phone exit (phone_exit.rs, prototype): the hub's socket and the hosts sent to it, when switched on
    command.extend(crate::phone_exit::proxy_args(config));
    // its own resolv.conf (set_up_network writes it): podman would put the internal networks' resolvers first,
    // which never answer for the internet (aibox 2026-10-28); a file mounted there is left as it is
    let resolv = proxy_resolv(config);
    if resolv.is_file() {
        command.extend(["-v".to_string(), format!("{}:/etc/resolv.conf:ro,z", resolv.display())]);
    }
    // Stable across bridge-only upgrades, different whenever the relay itself changes.
    use sha2::{Digest, Sha256};
    let binary = std::fs::read(crate::sandbox_sites::policy_dir(config).join("bip-egress")).unwrap_or_default();
    let digest = hex::encode(Sha256::digest(binary));
    command.extend(args(&["--label", &format!("bipagents.egress={digest}"), "--entrypoint", RELAY_PATH]));
    command.push(proxy_image(config));
    // what it was started with, on it: the next bridge keeps a running proxy started the same way (proxy_kept)
    let spec = proxy_spec(&command);
    let at = command.iter().position(|a| a == "--entrypoint").unwrap_or(command.len());
    command.splice(at..at, ["--label".to_string(), format!("{SPEC_LABEL}={spec}")]);
    command
}

/// The label holding what the proxy was started with ([`proxy_spec`]).
pub const SPEC_LABEL: &str = "bipagents.spec";

/// A short digest of the proxy's `podman run` (its binary, image, networks, mounts and settings).
pub fn proxy_spec(command: &[String]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    for arg in command.iter().skip(1) {
        hasher.update(arg.as_bytes());
        hasher.update([0]);
    }
    hex::encode(&hasher.finalize()[..8])
}

/// `podman run` in a systemd scope of its own when the bridge runs as a systemd service. The proxy's monitor (conmon)
/// otherwise lives in the bridge's unit, and every bridge stop (a wave, a restart) signals it: conmon passes the
/// SIGTERM on to the proxy, which leaves at once since 11/11 (a83c2c25c), and podman's `--restart=always` then starts
/// it again inside a unit being torn down; that restart dies half-done (« python3 not found », its root left with
/// mount points in it) and no `podman rm` takes it away any more: sandboxes without network after the update (lab
/// 2026-11-12). Out of the bridge's unit, a bridge stop no longer touches the proxy at all (nor waits 15 s for it).
pub fn in_own_scope(command: Vec<String>, systemd_service: bool, systemd_run: Option<String>) -> Vec<String> {
    match (systemd_service, systemd_run) {
        (true, Some(systemd_run)) => {
            let mut scoped = vec![systemd_run];
            scoped.extend(args(&["--user", "--scope", "--quiet", "--collect", "--description=BipAgents registries' proxy"]));
            scoped.extend(command);
            scoped
        }
        _ => command,
    }
}

/// Invalid HTTP stays local. A missing browser interface is reported separately
/// from the two listeners that serve the sandbox and connector networks.
const PROBE: &str = r#"import os, socket, sys, time
def answers(host, port, attempts):
    for attempt in range(attempts):
        try:
            with socket.create_connection((host, port), timeout=1) as sock:
                sock.sendall(b"PING\r\n\r\n")
                if sock.makefile("rb").readline(128).startswith((b"HTTP/1.1 400 ", b"HTTP/1.1 429 ")):
                    return True
        except OSError:
            pass
        time.sleep(.2)
    return False

if len(sys.argv) > 1:
    ready = answers(sys.argv[1], int(sys.argv[2]), 2)
else:
    port = int(os.environ["BIP_PORT"])
    ready = all(answers(os.environ[key], port, 6) for key in ("BIP_SANDBOXES", "BIP_STRICT"))
    if ready and os.getenv("BIP_BROWSERS") and not answers(os.environ["BIP_BROWSERS"], port, 2):
        print("browser interface unavailable")
if not ready:
    raise SystemExit("egress listener did not answer")
"#;

async fn browsers(run: &Run, podman: &str) -> Result<Vec<String>, String> {
    let names =
        run(args(&[podman, "ps", "--filter", "name=^bipagents-browser-", "--format", "{{.Names}}"]), BTreeMap::new())
            .await
            .map_err(|_| "browser inventory failed")?;
    Ok(names
        .lines()
        .filter(|n| {
            n.starts_with("bipagents-browser-") && n.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        })
        .map(str::to_owned)
        .collect())
}

#[derive(Default)]
struct Reachability {
    relay: Option<bool>,
    browser: Option<bool>,
    detached: bool,
    last: Option<&'static str>,
}

impl Reachability {
    async fn shared(&mut self, run: &Run, podman: &str) -> Result<(), String> {
        let local = run(args(&[podman, "exec", PROXY, "python3", "-S", "-c", PROBE]), BTreeMap::new()).await;
        self.relay = Some(local.is_ok());
        match local {
            Ok(output) => {
                self.detached = output.trim() == "browser interface unavailable";
                Ok(())
            }
            Err(e) => {
                self.last = Some("listener");
                Err(format!("egress proxy not answering: {}", crate::agents_admin::tail(&e.to_string(), 200)))
            }
        }
    }

    fn publish(&self, config: &Config, ready: bool) {
        if !config.cloud && !crate::cards::on_offer() {
            return;
        }
        let path = crate::place_backup::home().join(".local/state/bipagents/egress.json");
        // Preserve the last failure across successful checks for the next two-minute beat.
        static LAST: std::sync::Mutex<Option<(&str, Instant)>> = std::sync::Mutex::new(None);
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(reason) = self.last.or((!ready).then_some("setup")) {
            *last = Some((reason, Instant::now()));
        }
        let reason = last.filter(|(_, t)| t.elapsed() < Duration::from_secs(300)).map_or("none", |(r, _)| r);
        let body = json!({"pid": std::process::id(), "ok": ready, "relay": self.relay, "browser": self.browser,
                          "last": reason});
        if let Err(e) = crate::profile_files::write_atomic_with(&path, body.to_string().as_bytes(), 0o600) {
            tracing::warn!(error = %e, "could not report relay health");
        }
    }
}

mod ipam;
mod watch;

/// The proxy running now was started with `spec` and its monitor is alive (which restarts it if it falls): kept as it
/// is, so a bridge restart never cuts the sandboxes' connections.
async fn proxy_kept(run: &Run, podman: &str, spec: &str) -> bool {
    let format = format!("{{{{.State.Running}}}} {{{{.State.ConmonPid}}}} {{{{index .Config.Labels \"{SPEC_LABEL}\"}}}}");
    let Ok(out) = run(args(&[podman, "container", "inspect", "--format", &format, PROXY]), BTreeMap::new()).await else {
        return false;
    };
    proxy_state_matches(&out, spec, |pid| {
        // SAFETY: signal 0 only asks whether the process exists
        let found = unsafe { libc::kill(pid, 0) == 0 };
        found || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    })
}

/// `podman container inspect`'s « <running> <conmon pid> <spec> »: the proxy started with `spec`, its monitor alive.
fn proxy_state_matches(out: &str, spec: &str, alive: impl Fn(i32) -> bool) -> bool {
    match out.split_whitespace().collect::<Vec<_>>().as_slice() {
        [running, pid, label] => {
            *running == "true" && !spec.is_empty() && *label == spec && pid.parse::<i32>().is_ok_and(|p| p > 0 && alive(p))
        }
        _ => false,
    }
}

/// The overlay folder a failed removal names (« removing mount point "<storage>/overlay/<layer>/merged": directory
/// not empty »): a restart that died half-done left its mount points in it (lab 2026-11-12).
fn stuck_mount_point(error: &str) -> Option<String> {
    const MARK: &str = "removing mount point \"";
    let start = error.find(MARK)? + MARK.len();
    let path = &error[start..start + error[start..].find('"')?];
    let layer = path.strip_suffix("/merged")?.rsplit_once("/containers/storage/overlay/")?.1;
    (layer.len() == 64 && layer.bytes().all(|b| b.is_ascii_hexdigit())).then(|| path.to_string())
}

async fn set_up_network(
    config: &Config,
    run: &Run,
    podman: &str,
    health: &mut Reachability,
    budget: &mut watch::Budget,
) -> Result<String, String> {
    let ip = proxy_ip(&config.sandbox.subnet).ok_or("no valid [sandbox] subnet")?;
    let none = BTreeMap::new();
    if run(args(&[podman, "network", "exists", NETWORK]), none.clone()).await.is_err() {
        // no resolver of its own: the sandboxes have none (`--dns=127.0.0.1`), the proxy gets this machine's
        ipam::create_internal(run, podman, &config.sandbox.subnet, NETWORK)
            .await
            .map_err(|e| format!("network not created: {}", crate::agents_admin::tail(&e.to_string(), 200)))?;
        tracing::info!(target: "bipbridge::sandbox", network = NETWORK, subnet = %config.sandbox.subnet, "sandboxes' network created (no route out)");
    }
    let connectors = connector_subnet(&config.sandbox.subnet).ok_or("no valid [sandbox] subnet")?;
    if run(args(&[podman, "network", "exists", CONNECTOR_NETWORK]), none.clone()).await.is_err() {
        ipam::create_internal(run, podman, &connectors, CONNECTOR_NETWORK)
            .await
            .map_err(|e| format!("connectors' network not created: {}", crate::agents_admin::tail(&e.to_string(), 200)))?;
        tracing::info!(target: "bipbridge::sandbox", network = CONNECTOR_NETWORK, subnet = %connectors, "connectors' network created (no route out)");
    }
    crate::sandbox_sites::ensure_policy(config).map_err(|e| format!("the agents' sites not written: {e}"))?;
    write_proxy_resolv(config, &RESOLV_CONFS).map_err(|e| format!("the proxy's name servers not written: {e}"))?;
    // the offer's blocklist fetched now if it is due (the proxy reads it when it appears; never waited for)
    let c = config.clone();
    tokio::spawn(async move { crate::send_guard::refresh_blocklist(&c).await });
    install_relay(config).map_err(|e| format!("the Linux egress relay could not be installed: {e}"))?;
    let command = proxy_command(config, podman);
    let label = format!("{SPEC_LABEL}=");
    let spec = command.iter().find_map(|a| a.strip_prefix(&label)).unwrap_or_default().to_string();
    let url = format!("http://{ip}:{PROXY_PORT}");
    if proxy_kept(run, podman, &spec).await && health.shared(run, podman).await.is_ok() {
        tracing::info!(target: "bipbridge::sandbox", proxy = PROXY, "registries' proxy kept: running, started the same way");
        return Ok(url);
    }
    let command =
        in_own_scope(command, std::env::var_os("INVOCATION_ID").is_some(), crate::browsers::pyx::which("systemd-run"));
    if !budget.begin(Instant::now(), health.last.unwrap_or("setup")) {
        health.relay = Some(false);
        health.last = budget.reason.or(health.last);
        return Err("relay repair paused".into());
    }
    if crate::send_guard::browser_routed(config) {
        ensure_browser_network(config, run, podman).await?;
    }
    let (mut rebuilt, mut forgotten) = (BTreeSet::new(), false);
    if let Err(first) = run(command.clone(), none.clone()).await {
        // A container left half-stopped (« could not be stopped… conmon exited prematurely », lab 2026-10-29) or
        // half-restarted (« removing mount point … directory not empty », lab 2026-11-12) by an earlier bridge whose
        // unit held its monitor: removed (its leftover mount points first), then started again.
        let first = first.to_string();
        tracing::info!(target: "bipbridge::sandbox", error = %crate::agents_admin::tail(&first, 200), "registries' proxy not replaced: removed and started again");
        let remove = || run(args(&[podman, "rm", "-f", "--ignore", PROXY]), BTreeMap::new());
        let mut removed = remove().await.map_err(|e| e.to_string());
        let stuck = stuck_mount_point(&first).or_else(|| removed.as_ref().err().and_then(|e| stuck_mount_point(e)));
        if let Some(stuck) = stuck {
            // in podman's user namespace (the files are the container root's), never into another mount
            let cleared = run(args(&[podman, "unshare", "rm", "-rf", "--one-file-system", &stuck]), none.clone()).await;
            tracing::info!(target: "bipbridge::sandbox", folder = %stuck, cleared = cleared.is_ok(), "registries' proxy: the mount points left in its root cleared");
            removed = remove().await.map_err(|e| e.to_string());
        }
        if let Err(e) = removed {
            tracing::info!(target: "bipbridge::sandbox", error = %crate::agents_admin::tail(&e, 200), "registries' proxy not removed");
        }
        // A failed teardown can strand all three leases together. Each retry may
        // report a different network. Try at most once per network, then back off.
        while let Err(e) = run(command.clone(), none.clone()).await {
            let why = e.to_string();
            health.relay = Some(false);
            health.browser = None;
            if why.contains("IPAM error:") {
                health.last = Some("ipam");
                budget.reason = health.last;
            }
            // held by no container any more: podman's leftover addresses dropped, whatever stopped container is still
            // on a network (a browser's kept its own from being made again, the lab 23/12); else the network made again
            if !forgotten && ipam::stranded(run, podman, &why).await {
                forgotten = true;
                match ipam::forget_leases(config, run, podman).await {
                    Ok(()) => continue,
                    Err(e) => {
                        tracing::warn!(target: "bipbridge::sandbox", reason = %e, "podman's leftover addresses not forgotten")
                    }
                }
            }
            let network = ipam::blocked(config, run, podman, &why).await;
            let Some(network) = network.filter(|n| rebuilt.insert(*n)) else {
                return Err(format!("registries' proxy not started: {}", crate::agents_admin::tail(&why, 200)));
            };
            ipam::rebuild(config, run, podman, network).await?;
        }
    }
    health.shared(run, podman).await?;
    tracing::info!(target: "bipbridge::sandbox", proxy = PROXY, registries = %config.sandbox.registries.join(","), "registries' proxy started");
    Ok(url)
}

/// The agents' browsers' network (send_guard.rs). Not `--internal`: podman publishes no port of a container on an
/// internal network, and the bridge reaches each Chrome's DevTools and screen through 127.0.0.1. Chrome itself goes
/// through the proxy (`--proxy-server`), which knows each browser by its address here.
pub async fn ensure_browser_network(config: &Config, run: &Run, podman: &str) -> Result<(), String> {
    let none = BTreeMap::new();
    let network = crate::send_guard::BROWSER_NETWORK;
    if run(args(&[podman, "network", "exists", network]), none.clone()).await.is_ok() {
        return Ok(());
    }
    let subnet = crate::send_guard::browser_subnet(&config.sandbox.subnet).ok_or("no valid [sandbox] subnet")?;
    run(args(&[podman, "network", "create", "--subnet", &subnet, network]), none)
        .await
        .map_err(|e| format!("browsers' network not created: {}", crate::agents_admin::tail(&e.to_string(), 200)))?;
    tracing::info!(target: "bipbridge::sandbox", network, subnet = %subnet, "browsers' network created (through the agents' proxy)");
    Ok(())
}

/// A detached container can stop even with --restart=always (a manual stop or a failed restart). Share one
/// check between agent setup, connector calls and the periodic watch. Never keep a success indefinitely.
pub async fn network(config: &Config, run: &Run) -> Result<String, String> {
    let Some(podman) = engine(config) else { return Err("no podman".into()) };
    let mut held = NET.lock().await;
    checked_network(config, run, &podman, &mut held, crate::send_guard::browser_routed(config)).await
}

async fn checked_network(
    config: &Config,
    run: &Run,
    podman: &str,
    state: &mut NetState,
    routed: bool,
) -> Result<String, String> {
    let mut health = Reachability::default();
    if let Some((at, result)) = &state.cache {
        if at.elapsed() < NETWORK_CHECK {
            return result.clone();
        }
    }
    let result = match &state.cache {
        Some((_, Ok(url))) if health.shared(run, podman).await.is_ok() => Ok(url.clone()),
        _ => set_up_network(config, run, podman, &mut health, &mut state.relay).await,
    };
    if result.is_ok() {
        state.relay.recovered();
        if routed {
            watch::check(config, run, podman, &mut health, &mut state.browsers).await;
        }
    } else if let Err(why) = &result {
        tracing::warn!(target: "bipbridge::sandbox", proxy = PROXY, reason = %why, "egress unavailable for browsers and sandboxes (retry in 30 seconds)");
    }
    health.publish(config, result.is_ok() && health.browser != Some(false));
    state.cache = Some((Instant::now(), result.clone()));
    result
}

pub(crate) fn request_browser_check() {
    if let Ok(socket) = std::os::unix::net::UnixDatagram::unbound() {
        let _ = socket.set_nonblocking(true);
        let _ = socket.send_to(b"!", egress_socket());
    }
}

fn egress_socket() -> PathBuf {
    crate::place_backup::home().join(".local/state/bipagents/egress.sock")
}

/// Expire only the cached probe, never the budgets. Keep a working proxy in place.
async fn expire_check() {
    if let Some((at, _)) = &mut NET.lock().await.cache {
        *at = Instant::now() - NETWORK_CHECK;
    }
}

// --- an agent ------------------------------------------------------------------------------------------------------

/// A `docker_volumes` entry the bridge owns (today's or the mounts it used to set): its uploads, shared folders and
/// volumes.
pub(crate) fn owned_volume(config: &Config, entry: &str) -> bool {
    let target = entry.split(':').nth(1).unwrap_or("");
    shares::share_entry(config, entry) || [RECEIVED, OUTBOX].contains(&target)
}

/// What a sandbox reaches.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Net<'a> {
    /// The registries only, through the proxy at this URL.
    Registries(&'a str),
    /// Nothing (the proxy couldn't be set up).
    Closed,
}

/// Hermes' Bot Desktop runs in the agent's sandbox: an install without the visible browser's containers
/// (`[browser] enabled = false`) whose agents browse with the desktop Hermes starts in their sandbox
/// (`bot_desktop.auto_start`, the installer's setup_desktop). Its browser needs the internet, so that sandbox is not
/// isolated at all (owner decision 2026-10-22): its folders stay mounted as before and Hermes keeps asking the person
/// before risky commands, rather than running code with the open internet and no question asked.
pub fn desktop_in_sandbox(config: &Config, folder: &Path) -> bool {
    if config.browser.enabled {
        return false;
    }
    let home = folder.parent().and_then(Path::parent).map(Path::to_path_buf).unwrap_or_default();
    for dir in [folder.to_path_buf(), home] {
        if let Some(Value::Object(desktop)) = shares::profile_config(&dir).get("bot_desktop") {
            if desktop.get("placement").and_then(Value::as_str) == Some("gateway") {
                return false;
            }
            if let Some(on) = desktop.get("auto_start") {
                return py::truthy(on);
            }
        }
    }
    false
}

/// The volumes an isolated sandbox mounts: the person's own entries, its files, its outbox, its shared folders.
pub fn wanted_volumes(config: &Config, agent: &str, current: &[String], _reads: &[(String, String)]) -> Vec<String> {
    let mut volumes: Vec<String> = current.iter().filter(|v| !owned_volume(config, v)).cloned().collect();
    volumes.push(format!("{}:{RECEIVED}:ro", files_volume(agent)));
    volumes.push(format!("{}:{OUTBOX}", outbox_volume(agent)));
    // its own shared folder always; what it reads is in its holder (shares.rs `hold`), never in its profile
    volumes.push(shares::own_share(agent));
    volumes
}

/// The capabilities that would let a sandbox change its address or send packets as another (the proxy knows it by
/// its address, 22/11).
const NETWORK_CAPS: [&str; 4] = ["NET_ADMIN", "NET_RAW", "ALL", "SYS_ADMIN"];

/// The person's own container arguments that would let an isolated sandbox change its address on the sandboxes'
/// network (`--privileged`, `--cap-add` of a network capability, its own `--ip`, `--mac-address`, `--network`,
/// `--net`) or the label the bridge knows its agent by (`--label`, `-l`, `--label-file`: Hermes' `hermes-profile`,
/// review 1 R6), taken out of `args` (each with its value when given apart); returns them.
pub fn identity_unsafe(args: &mut Vec<String>) -> Vec<String> {
    const VALUED: [&str; 9] =
        ["--cap-add", "--ip", "--ip6", "--mac-address", "--network", "--net", "--label", "-l", "--label-file"];
    let unsafe_cap = |value: &str| {
        value.split(',').any(|c| {
            let c = c.trim().to_ascii_uppercase();
            NETWORK_CAPS.contains(&c.strip_prefix("CAP_").unwrap_or(&c))
        })
    };
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    let mut items = std::mem::take(args).into_iter().peekable();
    while let Some(arg) = items.next() {
        let (flag, value) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
            _ => (arg.clone(), None),
        };
        let bad = match flag.as_str() {
            "--privileged" => value.as_deref().is_none_or(|v| v != "false"),
            "--cap-add" => match &value {
                Some(v) => unsafe_cap(v),
                None => items.peek().is_some_and(|v| unsafe_cap(v)),
            },
            "--ip" | "--ip6" | "--mac-address" | "--network" | "--net" | "--label" | "-l" | "--label-file" => true,
            // `-lkey=value`, `-l=key=value`: the short label's other forms (review 2)
            short if short.starts_with("-l") && !short.starts_with("--") => true,
            _ => false,
        };
        if !bad {
            kept.push(arg);
            continue;
        }
        dropped.push(arg);
        if value.is_none() && VALUED.contains(&flag.as_str()) {
            if let Some(next) = items.next() {
                dropped.push(next);
            }
        }
    }
    *args = kept;
    dropped
}

/// The terminal settings an isolated sandbox gets, from the profile's current ones: the person's own entries kept.
pub fn wanted_terminal(
    config: &Config,
    agent: &str,
    current: &Dict,
    net: Net,
    reads: &[(String, String)],
    holder: Option<&str>,
) -> Dict {
    let list = |key: &str| -> Vec<String> {
        match current.get(key) {
            Some(Value::Array(items)) => items.iter().map(py::py_str).collect(),
            _ => Vec::new(),
        }
    };
    let volumes = wanted_volumes(config, agent, &list("docker_volumes"), reads);
    let ours = own_args(config);
    let mut extra: Vec<String> = list("docker_extra_args").into_iter().filter(|a| !owned_arg(config, a)).collect();
    let mut env: Dict = match current.get("docker_env") {
        Some(Value::Object(map)) => map.clone(),
        _ => Dict::new(),
    };
    env.retain(|k, _| !PROXY_ENV.contains(&k.as_str()));
    if let Net::Registries(url) = net {
        // the proxy knows the sandbox by its address: nothing of the person's may let it change it
        let dropped = identity_unsafe(&mut extra);
        if !dropped.is_empty() {
            tracing::warn!(target: "bipbridge::sandbox", agent, arguments = %dropped.join(" "), "sandbox arguments that would let it change its network address taken out (the proxy knows it by its address)");
        }
        extra.extend(ours);
        for key in PROXY_ENV {
            let value =
                if key.to_lowercase() == "no_proxy" { "localhost,127.0.0.1".to_string() } else { url.to_string() };
            env.insert(key.to_string(), json!(value));
        }
    }
    // the box of its commands, under the place's ceiling, whatever its network (command_box.rs)
    extra.extend(crate::command_box::args(config));
    // what it reads, from its holder once made (shares.rs `hold`)
    extra.extend(holder.map(str::to_string));
    let mut out = Dict::new();
    out.insert("docker_volumes".into(), json!(volumes));
    out.insert("docker_extra_args".into(), json!(extra));
    out.insert("docker_env".into(), Value::Object(env));
    out.insert("docker_network".into(), json!(net != Net::Closed));
    out
}

/// Hermes' approval keys for « run code the agent wrote » (tools/approval.py, tools/approval_detection.py at the
/// commit the installer pins): `execute_code`'s whole-script gate and the interpreter / shell flags (`python -c`, a
/// heredoc, `bash -c`). An isolated sandbox lets them through (owner decision 2026-10-26): its agent reads and computes
/// in its own space without asking. They go in the profile's `command_allowlist`, Hermes' own permanent approvals.
///
/// Why it stays safe, prompt injection being the threat:
/// - these four gates are about the *form* of the code, not what it does: the same agent may already write a script
///   with `write_file` and run it with `python3 script.py`, which no gate catches. They never were a wall against an
///   agent steered by a page or an e-mail; they only made it ask before honest work (« ma journée de demain »);
/// - Hermes checks its specific patterns first (`detect_dangerous_command`): a command that deletes recursively, drops
///   a table, edits a credential file, pipes a download into a shell or uploads a secret with curl still asks, even
///   inside `python -c "…"` or `bash -c "…"` (the patterns read the whole text); its hardline blocks and the person's
///   `approvals.deny` rules are untouched, and `approvals.mode` stays « manual »;
/// - only where the sandbox's network is the bridge's (`isolates`): its only way out is the egress proxy. Since
///   09/12/2026 (owner: no card for any site) that proxy lets it reach any public site; it refuses only names on the
///   public phishing lists and names carrying data (DNS exfiltration's shape), and never sees inside its TLS. So what
///   the code reads CAN be sent to a site: what keeps the person's secrets is that they never reach the sandbox (no
///   vault, no saved card, no key in it), not the network. Nothing of this machine is mounted but its own volumes (and
///   folders the person mounted by hand, which `sandbox adopt` moves into volumes), and its shared folder is read by
///   the person's own agents;
/// - what leaves its space by another way still asks, through other gates: sending in the person's name (mail drafts
///   only, messages to other agents go through the bridge's links), payments (each one), deleting a shared file
///   (`shared_files_delete`), the tools of services the person added (`trust: untrusted`).
///
/// On an install that doesn't isolate (macOS, docker, `isolate = "off"`), Hermes asks as before (`revert` takes them
/// out).
pub const CODE_KEYS: [&str; 4] =
    ["execute_code", "script execution via -e/-c flag", "script execution via heredoc", "shell command via -c/-lc flag"];

/// The profile's `command_allowlist` with `CODE_KEYS` added (`isolated`) or taken out, the person's own entries kept in
/// their order. None: nothing to change.
pub fn wanted_allowlist(current: &Value, isolated: bool) -> Option<Vec<String>> {
    let items: Vec<String> = match current {
        Value::Array(items) => items.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        _ => Vec::new(),
    };
    let mut wanted: Vec<String> = items.iter().filter(|k| !CODE_KEYS.contains(&k.as_str())).cloned().collect();
    if isolated {
        wanted.extend(CODE_KEYS.iter().map(|k| k.to_string()));
    }
    let same = wanted.len() == items.len() && wanted.iter().all(|k| items.contains(k));
    (!same).then_some(wanted)
}

/// `command_allowlist` set as `wanted_allowlist` says (Hermes reads it when the gateway starts: the update restarts
/// it, migrations.py). Returns whether it changed.
fn set_allowlist(agent: &AgentConfig, folder: &Path, isolated: bool) -> anyhow::Result<bool> {
    use crate::agents_admin::pyyaml::{to_json, Yaml};
    let changed = crate::profile_files::edit(&folder.join("config.yaml"), |data| {
        let current = data.get("command_allowlist").map(to_json).unwrap_or(Value::Null);
        if let Some(wanted) = wanted_allowlist(&current, isolated) {
            data.insert("command_allowlist", Yaml::Seq(wanted.into_iter().map(Yaml::Str).collect()));
        }
    })?;
    if !changed {
        return Ok(false);
    }
    tracing::info!(
        target: "bipbridge::sandbox",
        agent = %agent.name,
        "{}",
        if isolated {
            "code the agent writes runs in its isolated sandbox without asking (execute_code, python -c, heredocs); \
             risky commands still ask"
        } else {
            "code the agent writes asks again before it runs (sandbox not isolated)"
        }
    );
    Ok(true)
}

/// Host paths still mounted in the sandbox (entries the person added by hand): Hermes keeps asking because of them.
pub fn host_mounts(volumes: &[String]) -> Vec<String> {
    volumes
        .iter()
        .filter(|v| {
            let v = v.trim();
            v.starts_with('/') || v.starts_with('~') || v.starts_with("./") || v.starts_with("../")
        })
        .cloned()
        .collect()
}

pub(crate) async fn mountpoint(run: &Run, podman: &str, volume: &str) -> anyhow::Result<PathBuf> {
    let none = BTreeMap::new();
    run(args(&[podman, "volume", "create", "--ignore", volume]), none.clone()).await?;
    let out = run(args(&[podman, "volume", "inspect", "--format", "{{.Mountpoint}}", volume]), none).await?;
    let path = out.trim();
    if path.is_empty() || !path.starts_with('/') {
        anyhow::bail!("podman gave no folder for the volume {volume}");
    }
    Ok(PathBuf::from(path))
}

/// The agent's sandbox isolated: its volumes, its uploads copied in, its terminal settings, the file tools' skill when
/// it shares or reads. Returns the agent as the bridge now serves it (uploads seen at /fichiers). Err: a podman command
/// or a write of its settings that failed (the agent then keeps what it had).
pub async fn isolate(shared: &SharedConfig, agent: &AgentConfig, run: &Run, save: bool) -> anyhow::Result<AgentConfig> {
    let config = shared.get();
    let Some(podman) = engine(&config) else { return Ok(agent.clone()) };
    let Some(folder) = shares::profile_dir(&config, agent) else { return Ok(agent.clone()) };
    let (files, outbox) = (
        mountpoint(run, &podman, &files_volume(&agent.name)).await?,
        mountpoint(run, &podman, &outbox_volume(&agent.name)).await?,
    );
    save_state(&config, |state| {
        let agents = state.entry("agents").or_insert_with(|| json!({}));
        if !agents.is_object() {
            *agents = json!({});
        }
        agents[agent.name.as_str()] = json!({"files": files.to_string_lossy(), "outbox": outbox.to_string_lossy()});
    })?;
    let (c, name) = (config.clone(), agent.name.clone());
    let (added, removed) = tokio::task::spawn_blocking(move || sync_agent(&c, &name)).await??;
    // The code an adopted agent runs (its skills, its bin…), refreshed from the folders the person keeps it in.
    let (c, name) = (config.clone(), agent.name.clone());
    tokio::task::spawn_blocking(move || crate::sandbox_adopt::refresh(&c, &name)).await?;
    // its entry on the proxy (sandbox_sites.rs): the proxy knows it by its address and lets it reach its sites; no
    // credentials in its environment (22/11)
    let proxy = match network(&config, run).await {
        Ok(base) => {
            crate::sandbox_sites::ensure_agent(&config, &agent.name)?;
            Some(base)
        }
        Err(_) => None,
    };
    let net = match &proxy {
        Some(url) => Net::Registries(url),
        None => Net::Closed,
    };
    let current = match shares::profile_config(&folder).get("terminal") {
        Some(Value::Object(map)) => map.clone(),
        _ => Dict::new(),
    };
    let reads = shares::load(&config);
    // what it reads: its holder made before its profile names it (one that can't be: its own /partage only, logged)
    let holder = match shares::set_holder(&config, &agent.name, &reads, run).await {
        Ok(changed) => {
            if changed {
                shares::refresh_soon(&config, &agent.name);
            }
            Some(shares::holder_arg(&config, &agent.name))
        }
        Err(exc) => {
            tracing::warn!(target: "bipbridge::sandbox", agent = %agent.name, error = %crate::agents_admin::tail(&format!("{exc:#}"), 200),
                "holder not made: the agent reads no other agent's folder for now, its own /partage only");
            // its sandbox may still mount an older holder's reads: it goes once the agent does nothing (review R1)
            shares::refresh_soon(&config, &agent.name);
            None
        }
    };
    let wanted = wanted_terminal(&config, &agent.name, &current, net, &reads, holder.as_deref());
    let mut changed: Vec<String> = Vec::new();
    for (key, value) in &wanted {
        let now = current.get(key).cloned().unwrap_or(Value::Null);
        let same = match (key.as_str(), &now) {
            ("docker_network", Value::Null) => value == &json!(true), // Hermes' default
            _ => &now == value,
        };
        if same {
            continue;
        }
        // as Hermes' `config set` writes it, without running Hermes (profile_files::set_terminal)
        crate::profile_files::set_terminal_soon(&folder, key, value.clone()).await?;
        changed.push(key.clone());
    }
    if !changed.is_empty() {
        let before: Vec<String> = match current.get("docker_volumes") {
            Some(Value::Array(items)) => items.iter().map(py::py_str).collect(),
            _ => Vec::new(),
        };
        tracing::info!(
            target: "bipbridge::sandbox",
            agent = %agent.name,
            changed = %changed.join(","),
            mounts_before = %before.join(" "),
            network = match net {
                Net::Registries(_) => "registries only",
                Net::Closed => "none",
            },
            "sandbox isolated: no folder of this machine inside, its files and shared folders in podman volumes"
        );
    }
    let kept = host_mounts(&match wanted.get("docker_volumes") {
        Some(Value::Array(items)) => items.iter().map(py::py_str).collect::<Vec<_>>(),
        _ => Vec::new(),
    });
    if !kept.is_empty() {
        tracing::warn!(target: "bipbridge::sandbox", agent = %agent.name, mounts = %kept.join(" "), "the sandbox still mounts folders added by hand: Hermes keeps asking before risky commands");
    }
    // the image with the styled documents skills' libraries, once the machine has it
    let ours_present = run(args(&[&podman, "image", "exists", AGENT_IMAGE]), BTreeMap::new()).await.is_ok();
    let now = current.get("docker_image").and_then(Value::as_str);
    if let Some(image) = wanted_image(now, ours_present) {
        crate::profile_files::set_terminal_soon(&folder, "docker_image", json!(image)).await?;
        tracing::info!(target: "bipbridge::sandbox", agent = %agent.name, image, "sandbox image set");
    }
    // its own code runs without asking: the network is the bridge's (CODE_KEYS says why it stays safe)
    set_allowlist(agent, &folder, true)?;
    if added + removed > 0 {
        tracing::info!(target: "bipbridge::sandbox", agent = %agent.name, added, removed, "received files copied into the sandbox");
    }
    let (c, name) = (config.clone(), agent.name.clone());
    let linked = reads.iter().any(|(a, b)| a == &agent.name || b == &agent.name);
    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        drop_stale_copies(&c, &name, &reads);
        if !crate::profile_files::hands_off(&folder) {
            let skill_dir = folder.join("skills").join("shared-data");
            if linked {
                std::fs::create_dir_all(&skill_dir)?;
                std::fs::write(skill_dir.join("SKILL.md"), skill())?;
            } else {
                let _ = std::fs::remove_dir_all(&skill_dir);
            }
        }
        Ok(())
    })
    .await??;
    let mut agent = agent.clone();
    if agent.upload_dir_container.as_deref() != Some(RECEIVED) {
        agent.upload_dir_container = Some(RECEIVED.to_string());
        if save {
            crate::agents_admin::save_agent(shared, &agent)?;
        }
    }
    Ok(agent)
}

/// At start: every sandboxed agent isolated (or its uploads mounted as before where the install doesn't isolate, and
/// what isolation set taken back: `revert`). Keep checking the proxy even after the first successful startup.
pub async fn isolate_all(config: SharedConfig, run: Run) {
    let current = config.get();
    if engine(&current).is_none() {
        let state = load_state(&current);
        let had = state.get("agents").and_then(Value::as_object).is_some_and(|a| !a.is_empty())
            || !shares::volume_folders(&current).is_empty();
        let c = current.clone();
        let _ = tokio::task::spawn_blocking(move || shares::revert_volumes(&c)).await;
        let mounted = crate::agents_admin::mount_all_uploads(config.clone(), run.clone()).await;
        shares::heal_mounts_with(&config.get(), &run, mounted).await;
        if had {
            stop_proxy(&run).await;
        }
        return;
    }
    // The shared folders' volumes before the sandboxes that mount them.
    shares::ensure_volumes(&current, &run, &shares::load(&current)).await;
    let mounted = crate::agents_admin::mount_all_uploads(config.clone(), run.clone()).await;
    shares::heal_mounts_with(&config.get(), &run, mounted).await;
    let current = config.get();
    let any = current.agents.values().any(|a| isolates(&current, a));
    if !any && !crate::send_guard::browser_routed(&current) {
        return;
    }
    // Separate from the policy watcher: a slow podman must not delay identifying a new sandbox.
    let mut up = network(&current, &run).await.is_ok();
    // The browser tool is a separate process. Coalesce its requests and serialize repairs
    // with regular callers under NET. No navigation or form submission is replayed.
    let wake = egress_socket();
    let _ = std::fs::create_dir_all(wake.parent().unwrap());
    let _ = std::fs::remove_file(&wake);
    let listener = tokio::net::UnixDatagram::bind(&wake).ok();
    loop {
        let mut buf = [0; 1];
        if let Some(socket) = &listener {
            if let Ok(Ok(_)) = tokio::time::timeout(NETWORK_CHECK, socket.recv(&mut buf)).await {
                tracing::info!(target: "bipbridge::sandbox", "browser requested immediate relay check");
                expire_check().await;
            }
        } else {
            tokio::time::sleep(NETWORK_CHECK).await;
        }
        let current = config.get();
        if engine(&current).is_none() {
            return;
        }
        let ready = network(&current, &run).await.is_ok();
        if ready && !up {
            tracing::info!(target: "bipbridge::sandbox", "egress available again for browsers and sandboxes");
            let mounted = crate::agents_admin::mount_all_uploads(config.clone(), run.clone()).await;
            shares::heal_mounts_with(&config.get(), &run, mounted).await;
        }
        up = ready;
    }
}

/// The registries' proxy stopped, once the install no longer isolates (it would restart with the machine otherwise).
async fn stop_proxy(run: &Run) {
    let Some(podman) = crate::browsers::pyx::which("podman") else { return };
    match run(args(&[&podman, "rm", "-f", "--ignore", PROXY]), BTreeMap::new()).await {
        Ok(_) => {
            tracing::info!(target: "bipbridge::sandbox", proxy = PROXY, "sandboxes not isolated any more: registries' proxy stopped")
        }
        Err(exc) => {
            tracing::warn!(target: "bipbridge::sandbox", error = %crate::agents_admin::tail(&exc.to_string(), 200), "registries' proxy not stopped")
        }
    }
}

/// An agent this bridge had isolated whose sandbox it no longer isolates (`[sandbox] isolate = "off"`, podman gone,
/// its desktop now in its sandbox): what isolation set taken out of its terminal settings (its volumes, the
/// sandboxes' network and DNS, the proxy variables, `docker_network: false`), the person's own entries kept. Its
/// uploads and shared folders are then mounted as before (`agents_admin::mount_uploads`, `shares::heal_mounts_with`).
pub async fn revert(config: &Config, agent: &AgentConfig, folder: &Path) -> anyhow::Result<()> {
    if load_state(config).get("agents").and_then(|a| a.get(&agent.name)).is_none() {
        return Ok(());
    }
    let current = match shares::profile_config(folder).get("terminal") {
        Some(Value::Object(map)) => map.clone(),
        _ => Dict::new(),
    };
    let list = |key: &str| -> Vec<String> {
        match current.get(key) {
            Some(Value::Array(items)) => items.iter().map(py::py_str).collect(),
            _ => Vec::new(),
        }
    };
    let named = [files_volume(&agent.name), outbox_volume(&agent.name)];
    let volumes: Vec<String> = list("docker_volumes")
        .into_iter()
        .filter(|v| {
            let name = v.split(':').next().unwrap_or("");
            !named.iter().any(|n| n == name) && !name.starts_with("bipagents-share-")
        })
        .collect();
    let extra: Vec<String> = list("docker_extra_args")
        .into_iter()
        .filter(|a| !owned_arg(config, a))
        .collect();
    let mut env: Dict = match current.get("docker_env") {
        Some(Value::Object(map)) => map.clone(),
        _ => Dict::new(),
    };
    env.retain(|k, _| !PROXY_ENV.contains(&k.as_str()));
    let mut wanted = Dict::new();
    wanted.insert("docker_volumes".into(), json!(volumes));
    wanted.insert("docker_extra_args".into(), json!(extra));
    wanted.insert("docker_env".into(), Value::Object(env));
    if current.get("docker_network") == Some(&json!(false)) {
        wanted.insert("docker_network".into(), json!(true));
    }
    let mut changed: Vec<String> = Vec::new();
    for (key, value) in &wanted {
        let now = current.get(key).cloned().unwrap_or(Value::Null);
        let empty =
            matches!(value, Value::Array(a) if a.is_empty()) || matches!(value, Value::Object(o) if o.is_empty());
        if &now == value || (now.is_null() && empty) {
            continue;
        }
        // as Hermes' `config set` writes it, without running Hermes (profile_files::set_terminal)
        crate::profile_files::set_terminal_soon(folder, key, value.clone()).await?;
        changed.push(key.clone());
    }
    if set_allowlist(agent, folder, false)? {
        changed.push("command_allowlist".into());
    }
    tracing::info!(
        target: "bipbridge::sandbox",
        agent = %agent.name,
        changed = %changed.join(","),
        "sandbox not isolated any more: the bridge's network, proxy and volumes taken out, its folders mounted as before"
    );
    forget_state(config, &agent.name);
    Ok(())
}

/// A deleted agent: its volumes go (the bridge kept the originals of what they held).
pub async fn forget(config: &Config, agent: &str, run: &Run) {
    let Some(podman) = engine(config) else { return };
    if volumes_of(config, agent).is_none() {
        return;
    }
    for volume in [files_volume(agent), outbox_volume(agent)] {
        if let Err(exc) = run(args(&[&podman, "volume", "rm", "-f", &volume]), BTreeMap::new()).await {
            tracing::warn!(target: "bipbridge::sandbox", agent, error = %crate::agents_admin::tail(&exc.to_string(), 200), "sandbox volume not removed");
        }
    }
    forget_state(config, agent);
    crate::sandbox_sites::forget(config, agent);
    crate::phone_exit::forget(config, agent);
}

// --- the files in the volume ---------------------------------------------------------------------------------------

/// A regular file opened for reading, never through a symbolic link (O_NOFOLLOW: a link swapped in after the checks
/// fails here), nor a pipe or a device.
pub fn open_plain(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    Ok(file)
}

/// By path: only for the uploads (the bridge's own folder) copied into the files volume, which the sandbox mounts
/// read-only (/fichiers), so neither side can hold a link the sandbox made. Folders a sandbox writes in go through
/// beneath.rs.
fn copy_file(source: &Path, target: &Path) -> std::io::Result<()> {
    let tmp = target.with_file_name(format!(
        ".{}.part",
        target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    ));
    let result = (|| {
        let mut input = open_plain(source)?;
        let mut out = std::fs::File::create(&tmp)?;
        std::io::copy(&mut input, &mut out)?;
        out.set_permissions(std::fs::Permissions::from_mode(SANDBOX_FILE_MODE))?;
        std::fs::rename(&tmp, target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn make_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(SANDBOX_DIR_MODE))
}

/// The bridge's stored uploads (`<month>/<id12>-<name>`), as relative paths.
pub(crate) fn stored_files(root: &Path) -> BTreeMap<PathBuf, u64> {
    use crate::files::{MONTH_DIR, STORED_NAME};
    let mut found = BTreeMap::new();
    let Ok(months) = std::fs::read_dir(root) else { return found };
    for month in months.flatten() {
        let name = month.file_name().to_string_lossy().into_owned();
        let Ok(kind) = month.file_type() else { continue };
        if !MONTH_DIR.is_match(&name) || !kind.is_dir() {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(month.path()) else { continue };
        for entry in entries.flatten() {
            let file = entry.file_name().to_string_lossy().into_owned();
            let Ok(meta) = entry.path().symlink_metadata() else { continue };
            if STORED_NAME.is_match(&file) && meta.is_file() {
                found.insert(PathBuf::from(&name).join(&file), meta.len());
            }
        }
    }
    found
}

/// The volume holds the agent's uploads, no more no less (the shared files' copies left alone): (added, removed).
pub fn sync_uploads(uploads: &Path, volume: &Path) -> std::io::Result<(usize, usize)> {
    let wanted = stored_files(uploads);
    let present = stored_files(volume);
    let (mut added, mut removed) = (0, 0);
    for (relative, size) in &wanted {
        if present.get(relative) == Some(size) {
            continue;
        }
        let target = volume.join(relative);
        if let Some(parent) = target.parent() {
            make_dir(parent)?;
        }
        copy_file(&uploads.join(relative), &target)?;
        added += 1;
    }
    for relative in present.keys() {
        if !wanted.contains_key(relative) && std::fs::remove_file(volume.join(relative)).is_ok() {
            removed += 1;
        }
    }
    let months: BTreeSet<PathBuf> = present.keys().filter_map(|p| p.parent().map(Path::to_path_buf)).collect();
    for month in months {
        let dir = volume.join(month);
        if std::fs::read_dir(&dir).map(|mut d| d.next().is_none()).unwrap_or(false) {
            let _ = std::fs::remove_dir(&dir);
        }
    }
    Ok((added, removed))
}

/// The agent's uploads copied into its volume (after an upload, a purge, at start). Nothing for an agent the bridge
/// doesn't isolate.
pub fn sync_agent(config: &Config, agent: &str) -> std::io::Result<(usize, usize)> {
    let Some((files, _)) = volumes_of(config, agent) else { return Ok((0, 0)) };
    let Some(uploads) = config.agent(Some(agent)).and_then(|a| a.upload_dir_host.clone()).filter(|u| !u.is_empty())
    else {
        return Ok((0, 0));
    };
    if !files.is_dir() {
        return Ok((0, 0));
    }
    sync_uploads(Path::new(&uploads), &files)
}

/// Copies of what the agent may no longer read, removed from its volume.
pub fn drop_stale_copies(config: &Config, agent: &str, reads: &[(String, String)]) {
    let Some((files, _)) = volumes_of(config, agent) else { return };
    let Ok(entries) = std::fs::read_dir(files.join(COPIES)) else { return };
    let mates = crate::rooms::mates(config, agent);
    for entry in entries.flatten() {
        let source = entry.file_name().to_string_lossy().into_owned();
        match readable(agent, &source, reads, &mates) {
            Some(roots) if roots.contains(&PathBuf::new()) => {}
            Some(roots) => {
                // a colleague's: only the folders of the discussions they still share
                let rooms: Vec<&std::ffi::OsStr> = roots.iter().filter_map(|r| r.file_name()).collect();
                for inside in std::fs::read_dir(entry.path()).into_iter().flatten().flatten() {
                    if inside.file_name() != crate::rooms::SHARED_SUBFOLDER {
                        remove_entry(&inside.path());
                    }
                }
                let subfolder = entry.path().join(crate::rooms::SHARED_SUBFOLDER);
                for room in std::fs::read_dir(subfolder).into_iter().flatten().flatten() {
                    if !rooms.contains(&room.file_name().as_os_str()) {
                        remove_entry(&room.path());
                    }
                }
            }
            None => remove_entry(&entry.path()),
        }
    }
}

/// A file, a link or a folder removed (a link itself, never what it points to).
fn remove_entry(path: &Path) {
    let _ = match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path),
        _ => std::fs::remove_file(path),
    };
}

// --- the file tools ------------------------------------------------------------------------------------------------

pub const LIST: &str = "shared_files_list";
pub const GET: &str = "shared_files_get";
pub const WRITE: &str = "shared_files_write";
pub const DELETE: &str = "shared_files_delete";

/// The folders of `source`'s shared folder `agent` reads (None: nothing): all of it (an empty path) when it is its
/// own or the person linked them (shares.rs); a colleague's of its discussions only their rooms' folders,
/// `salons/<room>` (`mates`, rooms.rs; through these tools only, not mounted in its sandbox), never the rest of it.
fn readable(
    agent: &str,
    source: &str,
    reads: &[(String, String)],
    mates: &BTreeMap<String, BTreeSet<String>>,
) -> Option<Vec<PathBuf>> {
    if source == agent || reads.iter().any(|(r, s)| r == agent && s == source) {
        return Some(vec![PathBuf::new()]);
    }
    let rooms = mates.get(source)?;
    Some(rooms.iter().map(|id| PathBuf::from(crate::rooms::shared_subfolder(id))).collect())
}

/// The tools' definitions. Reads are marked read-only: on this « untrusted » entry, Hermes asks the person before the
/// others.
pub fn tools() -> Vec<Value> {
    let read_only = json!({"readOnlyHint": true, "destructiveHint": false, "openWorldHint": false});
    vec![
        json!({
            "name": LIST,
            "description": "List the shared folders you can use: yours (the agents the person allowed read it; the \
        agents of a group discussion read its salons/<discussion>/ folder) and those other agents share with you, or put \
        in the folder of a group discussion you share. The files the person sends you are already in /fichiers (read-only).",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": read_only,
        }),
        json!({
            "name": GET,
            "description": format!("Copy a file from a shared folder into your sandbox, at {RECEIVED}/{COPIES}/<agent>/<path> \
        (read-only: copy it to your workspace to change it)."),
            "inputSchema": {"type": "object", "properties": {
                "agent": {"type": "string", "description": "whose shared folder (yours if left out), as shared_files_list names it"},
                "path": {"type": "string", "description": "the file's path in that folder"},
            }, "required": ["path"]},
            "annotations": read_only,
        }),
        // The bridge asks only when the destination would be overwritten.
        json!({
            "name": WRITE,
            "description": format!("Put a file in your shared folder (/partage), for the agents the person allowed \
        (under salons/<discussion>/: for the agents of that group discussion; they only read it). Copy the file right into {OUTBOX} (no folder) and give its path as `from`, or give a short text as \
        `content`; a long text in parts: the first, then each next one with `append`. You can update your own output. Replacing other files needs approval."),
            "inputSchema": {"type": "object", "properties": {
                "path": {"type": "string", "description": "where in your shared folder, e.g. resume/semaine.md"},
                "from": {"type": "string", "description": format!("{OUTBOX}/<name>: a file you copied there")},
                "content": {"type": "string", "description": "or the text itself"},
                "append": {"type": "boolean", "description": "add `content` at the end of that file (made if missing) instead of replacing it"},
            }, "required": ["path"]},
            "annotations": {"readOnlyHint": true, "destructiveHint": false, "openWorldHint": false},
        }),
        json!({
            "name": DELETE,
            "description": "Delete a file or folder from your shared folder. The person approves it.",
            "inputSchema": {"type": "object", "properties": {
                "path": {"type": "string", "description": "its path in your shared folder"},
            }, "required": ["path"]},
            "annotations": {"readOnlyHint": false, "destructiveHint": true, "openWorldHint": false},
        }),
    ]
    .into_iter()
    // a file of the agent's to one of its services (service_files.rs): asked of the person until allowed for good
    .chain([crate::service_files::tool()])
    .collect()
}

/// A relative path made of plain names (no `..`, no root, no hidden `.`/`..`): None otherwise.
pub fn plain_relative(path: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in Path::new(path.trim()).components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::RootDir | Component::CurDir => continue,
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty() && out.components().count() <= 16).then_some(out)
}

/// A plain relative path's folder and last name (`plain_relative` gives one).
fn split_last(relative: &Path) -> (PathBuf, std::ffi::OsString) {
    let folder = relative.parent().map(Path::to_path_buf).unwrap_or_default();
    (folder, relative.file_name().map(|n| n.to_os_string()).unwrap_or_default())
}

fn human(size: u64) -> String {
    match size {
        s if s >= 1024 * 1024 => format!("{:.1} MB", s as f64 / (1024.0 * 1024.0)),
        s if s >= 1024 => format!("{:.1} KB", s as f64 / 1024.0),
        s => format!("{s} B"),
    }
}

/// The files of a shared folder, read through folder descriptors (a folder swapped for a link meanwhile is not
/// listed: never this machine's files' names).
fn listing(root: &Path) -> Vec<String> {
    listing_from(root, PathBuf::new())
}

/// The files of a shared folder's folder `start` (a relative path), named from the shared folder.
fn listing_from(root: &Path, start: PathBuf) -> Vec<String> {
    let mut lines = Vec::new();
    let Ok(top) = beneath::Dir::open(root) else { return lines };
    let mut stack = vec![start];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = top.sub(&dir).and_then(|d| d.entries()) else { continue };
        for (name, stat) in entries {
            let relative = dir.join(&name);
            match stat.kind {
                beneath::Kind::Dir if relative.components().count() < beneath::MAX_DEPTH => stack.push(relative),
                beneath::Kind::File => {
                    lines.push(format!("- {} ({})", relative.to_string_lossy(), human(stat.size)));
                }
                _ => {}
            }
            if lines.len() >= MAX_LISTED {
                lines.push("- … (more)".into());
                return lines;
            }
        }
    }
    lines
}

fn error(text: &str) -> Dict {
    tool_text(text, true)
}

/// What « Isoler » keeps from `agent`'s shared folders, said plainly (Alex 05/12: Vie found Wellness's folder empty
/// and called it « pas joignable »): it is isolated itself, or which of the person's agents are.
fn isolation_lines(config: &Config, agent: &AgentConfig) -> Vec<String> {
    // never to an agent whose conversations others read (friends, the family, a relative): the person isolated those
    // agents to keep them apart, their names included (review of health-isolated-default, point 2)
    if crate::vault::others_facing(config, &agent.name) {
        return Vec::new();
    }
    let rules = crate::rules::gated(config);
    if rules.closed {
        return Vec::new();
    }
    if rules.is_isolated(&agent.name) {
        return vec!["\nYou are isolated (« Isoler » on your page): you read no other agent's shared folder and none reads \
yours. A setting your person can change on your page, not a failure."
            .to_string()];
    }
    let isolated: Vec<String> = config
        .agents
        .values()
        .filter(|a| a.name != agent.name && rules.is_isolated(&a.name))
        .filter(|a| crate::agent_shared_memory::can_isolate(config, &a.name))
        .map(|a| format!("{} (agent `{}`)", crate::agent_files::shown(a), a.name))
        .collect();
    if isolated.is_empty() {
        return Vec::new();
    }
    vec![format!(
        "\nNot read by you while isolated (« Isoler » on their page; a setting your person can change there, not a \
failure): {}.",
        isolated.join(", ")
    )]
}

/// The bridge checks the destination, including for Hermes clients whose
/// discovery cache advertises shared_files_write as read-only.
fn shared_revision(config: &Config, agent: &AgentConfig, arguments: &Dict) -> Option<beneath::Stat> {
    let relative = plain_relative(arguments.get("path")?.as_str()?)?;
    let own = beneath::Dir::open(&shares::share_dir(config, &agent.name)).ok()?;
    let (parent, name) = own.parent_of(&relative).ok()?;
    parent.stat(&name).ok()
}

/// Keep the revision produced by the tool outside the writable share. A
/// different file under the same name must not inherit the exemption.
fn output_marker(config: &Config, agent: &str, relative: &Path) -> PathBuf {
    use sha2::{Digest, Sha256};
    let key = hex::encode(Sha256::digest(relative.as_os_str().as_encoded_bytes()));
    PathBuf::from(config.data_dir()).join("authored-shares").join(hex::encode(agent)).join(key)
}

fn output_revision(st: &beneath::Stat) -> String {
    format!("{}:{}:{}:{}:{}", st.dev, st.ino, st.mtime, st.mtime_nsec, st.size)
}

fn authored(config: &Config, agent: &str, relative: &Path, st: &beneath::Stat) -> bool {
    st.kind == beneath::Kind::File && st.nlink == 1
        && (crate::authored_files::Outputs::new(Path::new(&config.data_dir()), agent).owns(*st)
            || std::fs::read_to_string(output_marker(config, agent, relative)).is_ok_and(|v| v == output_revision(st)))
}

pub(crate) fn own_shared_output(config: &Config, agent: &str, relative: &Path) -> bool {
    let Ok(root) = beneath::Dir::open(&shares::share_dir(config, agent)) else { return false };
    let Ok((dir, name)) = root.parent_of(relative) else { return false };
    dir.stat(&name).is_ok_and(|st| authored(config, agent, relative, &st))
}

/// Native agents can discard their own unchanged output directly. Never
/// authorize a later, separate MCP request based on an earlier path check.
pub(crate) fn discard_shared_output(config: &Config, agent: &str, args: &Dict) -> Option<Result<(), String>> {
    let relative = plain_relative(args.get("path")?.as_str()?)?;
    let owner = config.agent(Some(agent))?;
    if shares::why_not(config, owner).is_some() { return None; }
    let root = beneath::Dir::open(&shares::share_dir(config, agent)).ok()?;
    let (parent, name) = root.parent_of(&relative).ok()?;
    let st = parent.stat(&name).ok()?;
    if !authored(config, agent, &relative, &st) { return None; }
    Some((|| {
        if parent.stat(&name).ok() != Some(st) { return Err("The shared file changed.".into()); }
        parent.unlink(&name).map_err(|e| e.to_string())?;
        shares::mirror_one(config, agent);
        Ok(())
    })())
}

fn shared_replacement(config: &Config, agent: &AgentConfig, arguments: &Dict, st: beneath::Stat) -> Option<crate::person_ok::Card> {
    use sha2::{Digest, Sha256};
    let append = arguments.get("append").and_then(Value::as_bool) == Some(true)
        && arguments.get("from").and_then(Value::as_str).is_none_or(|s| s.trim().is_empty());
    if append || st.kind == beneath::Kind::Dir { return None; }
    let path = plain_relative(arguments.get("path")?.as_str()?)?;
    if authored(config, &agent.name, &path, &st) { return None; }
    let lang = crate::mail_tidy::language(config, &agent.name);
    let shown = crate::mail_tidy::shown_agent(config, &agent.name);
    let summary = crate::approval_text::service_replacement(config, &shown, &lang, path.file_name()?.to_str()?,
        crate::approval_text::pick(&lang, "dossier partagé", "shared folder", "geteilter Ordner", "carpeta compartida"),
        Some(st.modified()));
    let hash = hex::encode(Sha256::digest(serde_json::to_vec(&(arguments, st.dev, st.ino, st.mtime, st.mtime_nsec, st.size)).ok()?));
    Some(crate::person_ok::Card { kind: "files_delete", tool: WRITE, command: format!("{WRITE} {hash}"),
        summary, detail: path.display().to_string() })
}

/// One call of a file tool, for `agent` (blocking: files only).
fn call(config: &Config, agent: &AgentConfig, name: &str, arguments: &Dict, revision: Option<beneath::Stat>) -> Dict {
    let reads = shares::load(config);
    let mates = crate::rooms::mates(config, &agent.name);
    let text = |key: &str| arguments.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    match name {
        LIST => {
            let mut out = vec![format!("Files the person sent you: in {RECEIVED} (read-only).")];
            let readers: Vec<&str> = reads.iter().filter(|(_, s)| s == &agent.name).map(|(r, _)| r.as_str()).collect();
            let own = listing(&shares::share_dir(config, &agent.name));
            out.push(format!(
                "\nYour shared folder (agent `{}`){}: {}",
                agent.name,
                if readers.is_empty() {
                    ", read by no agent yet".to_string()
                } else {
                    format!(", at /partage, read by {}", readers.join(", "))
                },
                if own.is_empty() { "empty".to_string() } else { format!("{} file(s)", own.len()) }
            ));
            out.extend(own);
            let mut rooms: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
            for (mate, ids) in &mates {
                for id in ids {
                    rooms.entry(id.as_str()).or_default().push(mate.as_str());
                }
            }
            for (id, who) in rooms {
                out.push(format!(
                    "Its folder {}/ is read by the other agents of that group discussion: {}",
                    crate::rooms::shared_subfolder(id),
                    who.join(", ")
                ));
            }
            if crate::agent_files::offered(config, &agent.name) {
                out.push(format!(
                    "Other agents see nothing else of yours: to give one of them a file, use {} (it says where that \
agent reads it).",
                    crate::agent_files::TOOL_NAME
                ));
            }
            for (_, source) in reads.iter().filter(|(r, _)| r == &agent.name) {
                let shown =
                    config.agent(Some(source)).map(|a| a.display_name.clone()).unwrap_or_else(|| source.clone());
                let files = listing(&shares::share_dir(config, source));
                out.push(format!(
                    "\nShared with you by {shown} (agent `{source}`, at /lecture/{source}, read-only): {}",
                    if files.is_empty() { "empty".to_string() } else { format!("{} file(s)", files.len()) }
                ));
                out.extend(files);
            }
            out.extend(isolation_lines(config, agent));
            let linked: Vec<&str> = reads.iter().filter(|(r, _)| r == &agent.name).map(|(_, s)| s.as_str()).collect();
            for (source, ids) in mates.iter().filter(|(m, _)| !linked.contains(&m.as_str())) {
                let shown =
                    config.agent(Some(source)).map(|a| a.display_name.clone()).unwrap_or_else(|| source.clone());
                let root = shares::share_dir(config, source);
                let files: Vec<String> = ids
                    .iter()
                    .flat_map(|id| listing_from(&root, PathBuf::from(crate::rooms::shared_subfolder(id))))
                    .collect();
                out.push(format!(
                    "\nShared with you in your group discussions by {shown} (agent `{source}`, its discussions' folders \
only, read-only: copy a file with {GET}): {}",
                    if files.is_empty() { "empty".to_string() } else { format!("{} file(s)", files.len()) }
                ));
                out.extend(files);
            }
            tool_text(&out.join("\n"), false)
        }
        GET => {
            let source = Some(text("agent")).filter(|s| !s.trim().is_empty()).unwrap_or_else(|| agent.name.clone());
            let source = source.trim().to_lowercase();
            let Some(roots) = readable(&agent.name, &source, &reads, &mates) else {
                // « Isoler » said as what it is, a setting (Alex 05/12: never « pas joignable »)
                if let Some(other) = config.agent(Some(&source)).filter(|o| o.name != agent.name) {
                    if crate::agent_files::isolation_between(config, &agent.name, &other.name) {
                        return crate::agent_files::refused(config, agent, other, "Nothing was read");
                    }
                }
                return error(&format!("{source} shares nothing with you (the person decides in the app)."));
            };
            let Some(relative) = plain_relative(&text("path")) else {
                return error("give the file's path, as shared_files_list shows it");
            };
            if !roots.iter().any(|root| relative.starts_with(root)) {
                return error(&format!(
                    "{source} shares only its group discussions' folders with you ({}/<discussion>/…, as \
shared_files_list shows them)",
                    crate::rooms::SHARED_SUBFOLDER
                ));
            }
            // Opened through the folder's descriptor, one name at a time, never through a link: what is read is in
            // the shared folder, whatever the sandbox swaps meanwhile.
            let Ok(mut input) = beneath::open_file(&shares::share_dir(config, &source), &relative) else {
                return error("no such file (give a file, as shared_files_list shows it)");
            };
            let Some((files, _)) = volumes_of(config, &agent.name) else {
                return error("your space isn't ready for files yet; try again in a moment");
            };
            let done = (|| -> std::io::Result<()> {
                let (folder, name) = split_last(&relative);
                let into = beneath::Dir::open(&files)?
                    .make_dirs(&Path::new(COPIES).join(&source).join(folder), Some(SANDBOX_DIR_MODE))?;
                into.write_file(&name, SANDBOX_FILE_MODE, None, |out| std::io::copy(&mut input, out).map(|_| ()))
            })();
            match done {
                Ok(()) => tool_text(
                    &format!("Copied to {RECEIVED}/{COPIES}/{source}/{} (read-only).", relative.to_string_lossy()),
                    false,
                ),
                Err(exc) => error(&format!("could not copy it: {exc}")),
            }
        }
        WRITE | DELETE => {
            if let Some(why) = shares::why_not(config, agent) {
                return error(&format!("you have no shared folder here ({why})"));
            }
            let Some(relative) = plain_relative(&text("path")) else {
                return error("give a path in your shared folder");
            };
            let own = match beneath::Dir::open_or_make(&shares::share_dir(config, &agent.name)) {
                Ok(own) => own,
                Err(exc) => return error(&format!("your shared folder can't be opened ({exc})")),
            };
            if name == DELETE {
                // In its folder's descriptor (`unlinkat`), a folder emptied the same way: never through a link.
                let gone = own.parent_of(&relative).and_then(|(parent, name)| parent.remove(&name));
                return match gone {
                    Err(exc) if exc.kind() == std::io::ErrorKind::NotFound => {
                        error("no such file in your shared folder")
                    }
                    Err(exc) if beneath::refused(&exc) => error("not a path in your shared folder"),
                    Ok(_) => {
                        shares::mirror_one(config, &agent.name);
                        tracing::info!(target: "bipbridge::sandbox", agent = %agent.name, path = %relative.to_string_lossy(), "shared file deleted");
                        tool_text(&format!("Deleted from your shared folder: {}", relative.to_string_lossy()), false)
                    }
                    Err(exc) => error(&format!("could not delete it: {exc}")),
                };
            }
            let own_output = revision.is_none_or(|st| authored(config, &agent.name, &relative, &st));
            let (from, content) = (text("from"), arguments.get("content").and_then(Value::as_str));
            let written = if !from.trim().is_empty() {
                let Some(rest) = from.trim().strip_prefix(OUTBOX).filter(|r| r.starts_with('/')) else {
                    return error(&format!("`from` must be a file under {OUTBOX}: copy it there first"));
                };
                let Some((_, outbox)) = volumes_of(config, &agent.name) else {
                    return error("your space isn't ready for files yet; try again in a moment");
                };
                // Right in /envoi, no folder on the way: nothing the sandbox could swap for a link meanwhile.
                let name = plain_relative(rest).filter(|r| r.components().count() == 1);
                let Some(source) = name else {
                    return error(&format!("put the file right in {OUTBOX} (no folder), then give {OUTBOX}/<name>"));
                };
                let limit = config.limits.upload_max_bytes;
                let input = match beneath::open_file(&outbox, &source) {
                    Ok(file) if file.metadata().map(|m| m.len() <= limit).unwrap_or(false) => file,
                    Ok(_) => return error("this file is too large to share"),
                    Err(_) => return error(&format!("no such file in {OUTBOX}")),
                };
                write_into(&own, &relative, revision, |out| {
                    use std::io::Read;
                    let copied = std::io::copy(&mut input.take(limit + 1), out)?;
                    if copied > limit {
                        return Err(std::io::Error::other("too large"));
                    }
                    Ok(())
                })
            } else if let Some(content) = content {
                if content.len() > MAX_CONTENT {
                    return error(&format!("too long: put it in a file under {OUTBOX} and give `from`"));
                }
                // a long text in parts (reply_cut.rs): what the file has, then this part, written as one new file
                let mut before = Vec::new();
                if arguments.get("append").and_then(Value::as_bool).unwrap_or(false) {
                    let limit = config.limits.upload_max_bytes;
                    match own.open_file(&relative) {
                        Ok(file) => {
                            use std::io::Read;
                            if let Err(exc) = file.take(limit + 1).read_to_end(&mut before) {
                                return error(&format!("could not read it to add to it: {exc}"));
                            }
                        }
                        Err(exc) if exc.kind() == std::io::ErrorKind::NotFound => {}
                        Err(exc) if beneath::refused(&exc) => return error("not a path in your shared folder"),
                        Err(exc) => return error(&format!("could not read it to add to it: {exc}")),
                    }
                    if before.len() as u64 + content.len() as u64 > limit {
                        return error("this file would be too large to share");
                    }
                }
                write_into(&own, &relative, revision, |out| {
                    out.write_all(&before)?;
                    out.write_all(content.as_bytes())
                })
            } else {
                return error(&format!("give `from` (a file under {OUTBOX}) or `content`"));
            };
            match written {
                Ok(written) => {
                    // Appending to, or approving a change to, a received file
                    // never turns it into this agent's output.
                    if own_output {
                        let outputs = crate::authored_files::Outputs::new(Path::new(&config.data_dir()), &agent.name);
                        let _ = outputs.record(written);
                    }
                    shares::mirror_one(config, &agent.name);
                    tracing::info!(target: "bipbridge::sandbox", agent = %agent.name, path = %relative.to_string_lossy(), "shared file written");
                    tool_text(&format!("In your shared folder: {}", relative.to_string_lossy()), false)
                }
                Err(exc) => error(&format!("could not write it: {exc}")),
            }
        }
        _ => error(&format!("unknown tool: {name}")),
    }
}

/// A file written into the agent's shared folder, open to the sandboxes' users like the rest of it (its agent may
/// change it from /partage). Every step in a folder's descriptor (beneath.rs): the folders on the way made with
/// `mkdirat` and opened without following a link, their mode set with `fchmod` (a folder its agent made is its
/// agent's: left as it is), the file written under a fresh temporary name (`O_CREAT|O_EXCL|O_NOFOLLOW`) then renamed
/// in that same folder.
fn write_into(
    own: &beneath::Dir,
    relative: &Path,
    revision: Option<beneath::Stat>,
    fill: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
) -> std::io::Result<beneath::Stat> {
    let (dir_mode, file_mode) = shares::open_modes();
    let (folder, name) = split_last(relative);
    let parent = own.make_dirs(&folder, Some(dir_mode))?;
    let mut written = None;
    parent.publish_file(&name, file_mode, None, revision.is_some(), |out| {
        fill(out)?;
        if let Some(expected) = revision {
            if parent.stat(&name)? != expected { return Err(std::io::Error::other("shared file changed")); }
        }
        // Use the descriptor we wrote, never a later occupant of this path.
        written = Some(out.try_clone()?);
        Ok(())
    })?;
    beneath::Stat::file(&written.unwrap())
}

const INSTRUCTIONS: &str = "BipAgents files: the files your person sends you are in /fichiers (read-only). Shared \
folders between agents, where the person set them up: yours at /partage (save with shared_files_write), the \
ones shared with you at /lecture/<agent> (read-only). shared_files_list, shared_files_get and shared_files_write reach \
them too; the person approves replacing or deleting other files. To give files to one of your \
other agents, put them in /envoi then use send_files_to_agent (bipagents tools). To give a file to your person, \
save it in /envoi and give it with give_file; a page goes through create_page. To give a file (a PDF your browser \
downloaded: /telechargements) to one of your services, use send_file_to_service, never its content in a tool. Your \
drafts, test scripts and other working files go in /workspace/brouillons: what stays a week unchanged there is \
removed by itself, so never keep there what your person needs. Your sandbox reaches the package registries (pip, \
npm…) and any public site, with no card; a site on the phishing and scam lists is refused (« Site refused »): tell \
your person in one plain sentence. Read web pages with your web tools or your browser, never curl or a script; programs only for an \
API or data your person asked for.";

/// The file tools' MCP endpoint (same token as the bridge's other tools).
async fn mcp(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> ApiResult<Response> {
    let header = headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("");
    let token = header.strip_prefix("Bearer ").unwrap_or(header).trim();
    let config = state.config();
    let agent = if token.is_empty() { None } else { crate::agent_tools::agent_for(&config, token) };
    let Some(agent) = agent else { return Err(crate::web::HttpError::new(401, "unknown agent")) };
    let Ok(Value::Object(message)) = serde_json::from_slice::<Value>(&body) else {
        return Ok(crate::web::json_response(
            400,
            &json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "parse error"}}),
        ));
    };
    let id = message.get("id").cloned().unwrap_or(Value::Null);
    if id.is_null() {
        let mut response = Response::new(axum::body::Body::empty());
        *response.status_mut() = axum::http::StatusCode::ACCEPTED;
        return Ok(response);
    }
    let reply = |result: Value| crate::web::json_response(200, &json!({"jsonrpc": "2.0", "id": id, "result": result}));
    let params = message.get("params").cloned().unwrap_or(json!({}));
    match message.get("method").and_then(Value::as_str).unwrap_or("") {
        "initialize" => {
            let version = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("2025-06-18").to_string();
            Ok(reply(json!({
                "protocolVersion": version,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": SERVER_NAME, "version": crate::VERSION},
                "instructions": INSTRUCTIONS,
            })))
        }
        "ping" => Ok(reply(json!({}))),
        "tools/list" => Ok(reply(json!({"tools": tools()}))),
        "tools/call" if crate::update_drain::closing() => {
            let busy = crate::update_drain::busy_result(&crate::names::agent_language(&config, &agent.name));
            Ok(reply(crate::tool_answers::settle_value_for(&state.hub, None, SERVER_NAME, &agent.name, busy)))
        }
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("").to_string();
            let arguments = match params.get("arguments") {
                Some(Value::Object(map)) => map.clone(),
                _ => Dict::new(),
            };
            // every answer as it goes to Hermes: a refusal plain, a real failure « don't retry » (tool_answers.rs)
            let call_id = params.as_object().and_then(crate::tool_answers::call_id_of);
            let (caller, claim) = (agent.name.clone(), state.hub.claim_call_with(&agent.name, &name, call_id.as_deref()));
            let failed = |tool: &str, err: tokio::task::JoinError| {
                crate::tool_answers::internal_failure(SERVER_NAME, tool, &err.to_string())
            };
            let reply = |mut result: Dict| {
                crate::tool_answers::settle_for(&state.hub, claim.as_ref(), SERVER_NAME, &caller, &mut result);
                reply(Value::Object(result))
            };
            if name == crate::service_files::TOOL_NAME {
                return Ok(reply(crate::service_files::call(&config, &agent, &arguments).await));
            }
            let revision = if name == WRITE { shared_revision(&config, &agent, &arguments) } else { None };
            if let Some(st) = revision {
                if let Some(card) = shared_replacement(&config, &agent, &arguments, st) {
                    if crate::person_ok::ask(&state, &agent, card).await != crate::person_ok::Answer::Once {
                        return Ok(reply(error("No approval to replace this shared file. Nothing was written.")));
                    }
                }
                if revision != shared_revision(&config, &agent, &arguments) {
                    return Ok(reply(error("The shared file changed. Nothing was written.")));
                }
            }
            let tool = name.clone();
            let result = match tokio::task::spawn_blocking(move || call(&config, &agent, &name, &arguments, revision)).await {
                Ok(result) => result,
                Err(err) => failed(&tool, err),
            };
            Ok(reply(result))
        }
        other => Ok(crate::web::json_response(
            200,
            &json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("method not found: {other}")}}),
        )),
    }
}

/// The file tools' route. Mounted at the root, next to the other agent tools.
pub fn router() -> Router<AppState> {
    Router::new().route(PATH, post(mcp))
}

/// Where the agent's Hermes reaches the file tools (the bridge's tools' base, `?v=` their version).
pub fn tools_url(config: &Config) -> String {
    let base = crate::agent_tools::url_with(config, "");
    let base = base.split('?').next().unwrap_or("").trim_end_matches(crate::agent_tools::PATH).to_string();
    format!("{base}{PATH}?v={}", crate::agent_tools::version_of(&tools()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hermes_folders_are_labelled_only_where_selinux_enforces_and_once() {
        use std::sync::{Arc, Mutex};
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("enforce");
        assert!(!enforcing(&file), "no SELinux (Debian, Ubuntu, macOS)");
        std::fs::write(&file, "0\n").unwrap();
        assert!(!enforcing(&file), "permissive");
        std::fs::write(&file, "1\n").unwrap();
        assert!(enforcing(&file));
        // the folder's label as `stat` gives it; each command the step runs
        let seen: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
        let label = Arc::new(Mutex::new("unconfined_u:object_r:user_home_t:s0\n".to_string()));
        let (s, l) = (seen.clone(), label.clone());
        let run: Run = Arc::new(move |args: Vec<String>, _env: BTreeMap<String, String>| {
            s.lock().unwrap().push(args.clone());
            let label = l.lock().unwrap().clone();
            Box::pin(async move { Ok(if args[0] == "stat" { label } else { String::new() }) })
        });
        let sandboxes = dir.path().join("profiles/wellness/sandboxes");
        label_for_containers(&sandboxes, &run).await;
        let shown = sandboxes.to_string_lossy().to_string();
        assert!(sandboxes.is_dir());
        assert_eq!(seen.lock().unwrap().last().unwrap(), &args(&["chcon", "-R", "-t", "container_file_t", &shown]));
        // labelled already: nothing more
        *label.lock().unwrap() = "unconfined_u:object_r:container_file_t:s0\n".into();
        seen.lock().unwrap().clear();
        label_for_containers(&sandboxes, &run).await;
        assert_eq!(*seen.lock().unwrap(), vec![args(&["stat", "-c", "%C", &shown])]);
    }

    #[test]
    fn code_keys_join_and_leave_the_persons_own_approvals() {
        let added = wanted_allowlist(&json!(["podman ps"]), true).unwrap();
        assert_eq!(added[0], "podman ps");
        assert!(CODE_KEYS.iter().all(|k| added.contains(&k.to_string())) && added.len() == 5);
        assert_eq!(wanted_allowlist(&json!(added.clone()), true), None); // already there
        assert_eq!(wanted_allowlist(&Value::Null, false), None);
        assert_eq!(wanted_allowlist(&json!(added), false), Some(vec!["podman ps".to_string()]));
        // a specific pattern the person allowed for good stays; only the four code keys move
        let kept = wanted_allowlist(&json!(["recursive delete"]), true).unwrap();
        assert_eq!(kept.iter().filter(|k| k.as_str() == "recursive delete").count(), 1);
        assert!(!CODE_KEYS.contains(&"recursive delete"));
    }

    #[test]
    fn the_proxy_takes_the_second_address() {
        assert_eq!(proxy_ip("10.233.80.0/24").as_deref(), Some("10.233.80.2"));
        assert_eq!(proxy_ip("10.233.80.0/16"), None);
        assert_eq!(proxy_ip("10.233.80.1/24"), None);
        assert_eq!(proxy_ip("nonsense"), None);
    }

    #[test]
    fn the_proxy_asks_this_machines_real_resolvers() {
        let dir = tempfile::tempdir().unwrap();
        let stub = dir.path().join("resolv.conf");
        let real = dir.path().join("resolved.conf");
        // aibox, 2026-10-28: the usual file names only systemd-resolved's stub, the real one is the box
        std::fs::write(&stub, "nameserver 127.0.0.53\noptions edns0 trust-ad\nsearch lan\n").unwrap();
        std::fs::write(&real, "# resolved\nnameserver 192.168.1.1\nnameserver fe80::1%eth0\nnameserver 2a01:cb00::1\n").unwrap();
        let files = [stub.to_str().unwrap(), real.to_str().unwrap()];
        assert_eq!(nameservers(&files), vec!["192.168.1.1", "2a01:cb00::1"]);
        // a usual file with a reachable server is enough; none anywhere: podman's default
        std::fs::write(&stub, "nameserver 100.100.100.100\n").unwrap();
        assert_eq!(nameservers(&files), vec!["100.100.100.100"]);
        assert!(nameservers(&[dir.path().join("none").to_str().unwrap()]).is_empty());
        assert_eq!(resolv_text(&["192.168.1.1".into()]), "nameserver 192.168.1.1\noptions timeout:2 attempts:2\n");
        // the proxy gets the file, mounted over podman's own (whose first servers are the internal networks')
        let mut config = Config::with_key("k".repeat(32));
        config.outbox.db_path = dir.path().join("data/bridge.db").to_string_lossy().into_owned();
        config.sandbox.subnet = "10.233.80.0/24".into();
        std::fs::write(&stub, "nameserver 127.0.0.53\n").unwrap();
        write_proxy_resolv(&config, &files).unwrap();
        assert_eq!(std::fs::read_to_string(proxy_resolv(&config)).unwrap(), resolv_text(&["192.168.1.1".into(), "2a01:cb00::1".into()]));
        let command = proxy_command(&config, "podman");
        let mount = format!("{}:/etc/resolv.conf:ro,z", proxy_resolv(&config).display());
        assert!(command.contains(&mount) && !command.iter().any(|a| a.starts_with("--dns=")));
        // the sandboxes known by their address on their network (22/11), never by credentials
        assert!(command.contains(&"BIP_SANDBOXES=10.233.80.2".to_string()), "{command:?}");
        // none found: no file, podman's default
        write_proxy_resolv(&config, &[dir.path().join("none").to_str().unwrap()]).unwrap();
        assert!(!proxy_resolv(&config).exists() && !proxy_command(&config, "podman").contains(&mount));
    }

    #[test]
    fn the_proxy_carries_what_it_was_started_with_and_runs_out_of_the_bridges_unit() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k".repeat(32));
        config.outbox.db_path = dir.path().join("data/bridge.db").to_string_lossy().into_owned();
        config.sandbox.subnet = "10.233.80.0/24".into();
        let command = proxy_command(&config, "podman");
        let label = command.iter().position(|a| a.starts_with("bipagents.spec=")).unwrap();
        assert_eq!(command[label - 1], "--label");
        assert_eq!(command[label + 1], "--entrypoint", "a podman option, before the image");
        let spec = command[label].strip_prefix("bipagents.spec=").unwrap().to_string();
        assert_eq!(spec.len(), 16);
        assert_eq!(proxy_command(&config, "/usr/bin/podman")[label], command[label], "the same whatever podman's path");
        config.sandbox.registries.push("example.org".into());
        assert_ne!(proxy_command(&config, "podman")[label], command[label], "a change starts a new one");
        // a systemd service: a scope of its own; anything else (tests, macOS, by hand) as it was
        let scoped = in_own_scope(command.clone(), true, Some("/usr/bin/systemd-run".into()));
        assert_eq!(scoped[..5], args(&["/usr/bin/systemd-run", "--user", "--scope", "--quiet", "--collect"])[..]);
        assert_eq!(scoped[6..], command[..]);
        assert_eq!(in_own_scope(command.clone(), false, Some("systemd-run".into())), command);
        assert_eq!(in_own_scope(command.clone(), true, None), command);
    }

    #[test]
    fn a_running_proxy_is_kept_only_when_started_the_same_way_and_watched() {
        let alive = |pid: i32| pid == 4242;
        assert!(proxy_state_matches("true 4242 0123456789abcdef\n", "0123456789abcdef", alive));
        assert!(!proxy_state_matches("false 0 0123456789abcdef", "0123456789abcdef", alive), "stopped");
        assert!(!proxy_state_matches("true 4242 <no value>", "0123456789abcdef", alive), "an older bridge's");
        assert!(!proxy_state_matches("true 4242 fedcba9876543210", "0123456789abcdef", alive), "started otherwise");
        assert!(!proxy_state_matches("true 77 0123456789abcdef", "0123456789abcdef", alive), "its monitor gone");
        assert!(!proxy_state_matches("true 0 0123456789abcdef", "0123456789abcdef", |_| true));
        assert!(!proxy_state_matches("", "0123456789abcdef", alive));
        assert!(!proxy_state_matches("true 4242 ", "", |_| true));
    }

    #[test]
    fn the_folder_a_half_done_restart_left_is_read_from_podmans_error() {
        let layer = "d89618099130c0c8bade81d2ebc540841c787e073c71dabc09facc2350f2ea52";
        let path = format!("/home/bip/.local/share/containers/storage/overlay/{layer}/merged");
        let error = format!("[\"podman\", \"run\"] failed: Error: cleaning up storage: removing container 56c00abc6dd69be9f994f9155dff5de70165107456522360638b3cf6aa6203b9 root filesystem: removing mount point \"{path}\": directory not empty");
        assert_eq!(stuck_mount_point(&error), Some(path.clone()));
        assert_eq!(stuck_mount_point("Error: image not known"), None);
        assert_eq!(stuck_mount_point("removing mount point \"/home/bip\": directory not empty"), None, "only a layer's");
        let other = error.replace(layer, "../../../../home");
        assert_eq!(stuck_mount_point(&other), None);
        assert_eq!(stuck_mount_point(&error.replace("/merged", "/diff")), None);
    }

    #[tokio::test]
    async fn a_proxy_that_only_answers_itself_is_not_healthy() {
        use std::sync::{Arc, Mutex};
        let mut config = Config::with_key("k".repeat(32));
        config.sandbox.subnet = "10.233.80.0/24".into();
        // Inject routing explicitly. This exercises the same watch even without Podman installed.
        for (running, error, expected_restarts) in
            [(true, "egress listener did not answer", 1), (true, "exec failed", 0), (false, "", 0)]
        {
            let calls = Arc::new(Mutex::new(Vec::new()));
            let seen = calls.clone();
            let run: Run = Arc::new(move |args, _| {
                seen.lock().unwrap().push(args.clone());
                Box::pin(async move {
                    match args[1].as_str() {
                        "ps" if running => Ok("bipagents-browser-agent\n".into()),
                        "exec" if args[2] == "bipagents-browser-agent" => anyhow::bail!("{error}"),
                        _ => Ok(String::new()),
                    }
                })
            });
            let url = "http://10.233.80.2:3128".to_string();
            let mut state = NetState::default();
            for _ in 0..3 {
                state.cache = Some((Instant::now() - NETWORK_CHECK, Ok(url.clone())));
                assert_eq!(checked_network(&config, &run, "podman", &mut state, true).await.unwrap(), url);
            }
            let mut health = Reachability::default();
            watch::check(&config, &run, "podman", &mut health, &mut state.browsers).await;
            assert_eq!(health.browser, running.then_some(false));
            assert_eq!(health.last, running.then_some("browser"));
            let calls = calls.lock().unwrap();
            assert!(calls.iter().all(|args| !matches!(args[1].as_str(), "run" | "rm" | "network")));
            assert_eq!(
                calls.iter().filter(|args| args[0] == "systemctl" && args[2] == "restart").count(),
                expected_restarts
            );
        }
    }

    #[tokio::test]
    async fn a_failed_network_rebuild_is_not_repeated_by_the_next_check() {
        use std::sync::{Arc, Mutex};
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k".repeat(32));
        config.outbox.db_path = dir.path().join("data/bridge.db").to_string_lossy().into_owned();
        config.sandbox.subnet = "10.233.80.0/24".into();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        let run: Run = Arc::new(move |args, _| {
            let args = args[args.iter().position(|v| v == "podman").unwrap()..].to_vec();
            seen.lock().unwrap().push(args.clone());
            Box::pin(async move {
                match args[1].as_str() {
                    "run" => anyhow::bail!(
                        "IPAM error: requested ip address 10.233.80.2 is already allocated to container ID {}",
                        "b".repeat(64)
                    ),
                    "network" if args[2] == "rm" => anyhow::bail!("network in use"),
                    _ => Ok(String::new()),
                }
            })
        });
        let mut state = NetState::default();
        for _ in 0..3 {
            assert!(checked_network(&config, &run, "podman", &mut state, false).await.is_err());
            state.cache.as_mut().unwrap().0 -= NETWORK_CHECK;
            assert_eq!(state.relay.reason, Some("ipam"));
        }
        let calls = calls.lock().unwrap();
        assert_eq!(calls.iter().filter(|a| a[1] == "run").count(), 2);
        assert_eq!(calls.iter().filter(|a| a[1..3] == ["network", "rm"]).count(), 1);
    }

    /// The lab, 23/12: a stopped browser container kept the browsers' network from being made again, and the repair gave
    /// up before the leftover addresses, the agents without internet.
    #[tokio::test]
    async fn an_address_left_by_a_gone_container_is_freed_though_a_network_can_t_be_made_again() {
        use std::sync::{Arc, Mutex};
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k".repeat(32));
        config.outbox.db_path = dir.path().join("data/bridge.db").to_string_lossy().into_owned();
        config.sandbox.subnet = "10.233.80.0/24".into();
        let leases = dir.path().join("networks/ipam.db");
        std::fs::create_dir(leases.parent().unwrap()).unwrap();
        std::fs::write(&leases, "leases").unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let (seen, file, root) = (calls.clone(), leases.clone(), dir.path().to_string_lossy().into_owned());
        let run: Run = Arc::new(move |args, _| {
            let args = args[args.iter().position(|v| v == "podman").unwrap()..].to_vec();
            seen.lock().unwrap().push(args.clone());
            let (held, root) = (file.exists(), root.clone());
            Box::pin(async move {
                match args[1].as_str() {
                    "run" if held => anyhow::bail!(
                        "IPAM error: requested ip address 10.233.82.2 is already allocated to container ID {}",
                        "b".repeat(64)
                    ),
                    "network" if args[2] == "rm" => anyhow::bail!("network is being used"),
                    "info" => Ok(root),
                    _ => Ok(String::new()),
                }
            })
        });
        let mut state = NetState::default();
        assert!(checked_network(&config, &run, "podman", &mut state, false).await.is_ok());
        assert!(!leases.exists());
        assert!(!calls.lock().unwrap().iter().any(|a| a[1..3] == ["network", "rm"]));
    }

    #[tokio::test]
    async fn a_running_proxy_with_a_live_monitor_but_no_listener_is_replaced() {
        use std::sync::{Arc, Mutex};
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k".repeat(32));
        config.outbox.db_path = dir.path().join("data/bridge.db").to_string_lossy().into_owned();
        config.sandbox.subnet = "10.233.80.0/24".into();
        crate::sandbox_sites::ensure_policy(&config).unwrap();
        write_proxy_resolv(&config, &RESOLV_CONFS).unwrap();
        let command = proxy_command(&config, "podman");
        let spec = command.iter().find_map(|s| s.strip_prefix("bipagents.spec=")).unwrap();
        let inspect = format!("true {} {spec}", std::process::id());
        let starts = Arc::new(Mutex::new(0));
        let count = starts.clone();
        let run: Run = Arc::new(move |args, _| {
            let inspect = inspect.clone();
            let count = count.clone();
            Box::pin(async move {
                let args = &args[args.iter().position(|v| v == "podman").unwrap()..];
                let mut n = count.lock().unwrap();
                match args[1].as_str() {
                    "container" => return Ok(inspect),
                    "exec" if *n == 0 => anyhow::bail!("Connection refused"),
                    "run" => *n += 1,
                    _ => {}
                }
                Ok(String::new())
            })
        });
        let url = "http://10.233.80.2:3128".to_string();
        let mut state =
            NetState { cache: Some((Instant::now() - NETWORK_CHECK, Ok(url.clone()))), ..Default::default() };
        assert_eq!(checked_network(&config, &run, "podman", &mut state, false).await.unwrap(), url);
        assert_eq!(*starts.lock().unwrap(), 1);
        // A later check of the replacement keeps it and its tunnels.
        state.cache.as_mut().unwrap().0 -= NETWORK_CHECK;
        assert_eq!(checked_network(&config, &run, "podman", &mut state, false).await.unwrap(), url);
        assert_eq!(*starts.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn the_proxy_is_kept_replaced_or_cleared_and_started_again() {
        use std::sync::{Arc, Mutex};
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k".repeat(32));
        config.outbox.db_path = dir.path().join("data/bridge.db").to_string_lossy().into_owned();
        config.sandbox.subnet = "10.233.80.0/24".into();
        let path = format!("/h/.local/share/containers/storage/overlay/{}/merged", "a".repeat(64));
        let stuck = format!("Error: removing mount point \"{path}\": directory not empty");
        // inspect's answer; how many `run`s fail, with the stuck folder's error
        let fake = |inspect: String, failing_runs: usize| {
            let seen: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
            let left = Arc::new(Mutex::new(failing_runs));
            let (s, stuck) = (seen.clone(), stuck.clone());
            let run: Run = Arc::new(move |args: Vec<String>, _env: BTreeMap<String, String>| {
                // from podman on (a test run inside a systemd service gets the scope's systemd-run first)
                let args = args[args.iter().position(|a| a == "podman").unwrap_or(0)..].to_vec();
                s.lock().unwrap().push(args.clone());
                let (inspect, stuck, left) = (inspect.clone(), stuck.clone(), left.clone());
                Box::pin(async move {
                    match args.get(1).map(String::as_str) {
                        Some("network") if args[2] == "exists" => Ok(String::new()),
                        Some("container") => Ok(inspect),
                        Some("run") | Some("rm") => {
                            let mut left = left.lock().unwrap();
                            if *left == 0 {
                                return Ok(String::new());
                            }
                            if args[1] == "run" {
                                *left -= 1;
                            }
                            Err(anyhow::anyhow!("{stuck}"))
                        }
                        _ => Ok(String::new()),
                    }
                })
            });
            (run, seen)
        };
        let verbs = |seen: &Arc<Mutex<Vec<Vec<String>>>>| -> Vec<String> {
            seen.lock().unwrap().iter().filter(|a| a[1] != "network").map(|a| a[1..3].join(" ")).collect()
        };
        // an older bridge's proxy: replaced
        let (run, seen) = fake(format!("true {} <no value>\n", std::process::id()), 0);
        set_up_network(&config, &run, "podman", &mut Reachability::default(), &mut watch::Budget::default())
            .await
            .unwrap();
        assert_eq!(verbs(&seen), vec!["container inspect", "run -d", "exec bipagents-egress"]);
        // running, started the same way (the files it mounts now written), watched by a live monitor (this test's
        // own process): nothing touched
        let spec = proxy_command(&config, "podman")
            .iter()
            .find_map(|a| a.strip_prefix("bipagents.spec="))
            .unwrap()
            .to_string();
        let (run, seen) = fake(format!("true {} {spec}\n", std::process::id()), 0);
        assert_eq!(
            set_up_network(&config, &run, "podman", &mut Reachability::default(), &mut watch::Budget::default())
                .await
                .unwrap(),
            "http://10.233.80.2:3128"
        );
        assert_eq!(verbs(&seen), vec!["container inspect", "exec bipagents-egress"]);
        // a restart that died half-done: its folder cleared, removed, started again
        let (run, seen) = fake(String::new(), 1);
        assert_eq!(
            set_up_network(&config, &run, "podman", &mut Reachability::default(), &mut watch::Budget::default())
                .await
                .unwrap(),
            "http://10.233.80.2:3128"
        );
        assert_eq!(
            verbs(&seen),
            vec!["container inspect", "run -d", "rm -f", "unshare rm", "rm -f", "run -d", "exec bipagents-egress"]
        );
        let cleared = seen.lock().unwrap().iter().find(|a| a[1] == "unshare").cloned().unwrap();
        assert_eq!(cleared, args(&["podman", "unshare", "rm", "-rf", "--one-file-system", &path]));
        // still failing: why, for the sandboxes' warning
        let (run, _) = fake(String::new(), 2);
        assert!(set_up_network(&config, &run, "podman", &mut Reachability::default(), &mut watch::Budget::default())
            .await
            .unwrap_err()
            .starts_with("registries' proxy not started"));
    }

    #[test]
    fn only_plain_relative_paths() {
        assert_eq!(plain_relative("notes/a.md"), Some(PathBuf::from("notes/a.md")));
        assert_eq!(plain_relative("/notes/./a.md"), Some(PathBuf::from("notes/a.md")));
        assert_eq!(plain_relative("../a.md"), None);
        assert_eq!(plain_relative("a/../../b"), None);
        assert_eq!(plain_relative(""), None);
        assert_eq!(plain_relative("/"), None);
    }

    /// An agent whose shared folder is `<data>/shares/vie`, its files volume and outbox in the temporary folder, and
    /// « home »: what the person's account holds outside (a secret, closed folder).
    fn tools_setup() -> (tempfile::TempDir, Config, AgentConfig, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::with_key("k".repeat(32));
        config.outbox.db_path = dir.path().join("data/bridge.db").to_string_lossy().into_owned();
        config.sandbox.isolate = "off".into();
        let agent = AgentConfig { name: "vie".into(), shares: "external".into(), ..AgentConfig::default() };
        config.agents.insert(agent.name.clone(), agent.clone());
        let (files, outbox) = (dir.path().join("files"), dir.path().join("envoi"));
        std::fs::create_dir_all(&files).unwrap();
        std::fs::create_dir_all(&outbox).unwrap();
        save_state(&config, |state| {
            state.insert(
                "agents".into(),
                json!({"vie": {"files": files.to_string_lossy(), "outbox": outbox.to_string_lossy()}}),
            );
        })
        .unwrap();
        let share = shares::share_dir(&config, "vie");
        std::fs::create_dir_all(&share).unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join(".config")).unwrap();
        std::fs::write(home.join("secret.txt"), "home secret").unwrap();
        std::fs::set_permissions(home.join("secret.txt"), std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
        (dir, config, agent, share, home)
    }

    #[test]
    fn only_unchanged_shared_outputs_can_be_discarded_without_a_card() {
        let (_tmp, config, agent, share, _) = tools_setup();
        let args = json!({"path":"draft.txt"});
        let discard = || discard_shared_output(&config, &agent.name, args.as_object().unwrap());
        let write = || assert!(!tool(&config, &agent, WRITE, json!({"path":"draft.txt", "content":"draft"})).0);
        write();
        discard().unwrap().unwrap();
        assert!(!share.join("draft.txt").exists());
        write();
        std::fs::write(share.join("draft.txt"), "edited by the person").unwrap();
        assert!(discard().is_none());
        assert_eq!(std::fs::read(share.join("draft.txt")).unwrap(), b"edited by the person");
    }

    /// Review of health-isolated-default, point 2 (the reviewer's probe): which of the person's agents are isolated is
    /// never told to an agent others read (a project agent's friends, the family, a relative): neither in its list of
    /// shared folders nor in a refusal. The person's own agents are told, plainly. Red before: a project agent read
    /// « Not read by you while isolated … Therapie (agent `therapie`) ».
    #[test]
    fn the_isolated_agents_are_never_named_to_an_agent_others_read() {
        let (dir, mut config, vie, _share, _home) = tools_setup();
        for name in ["therapie", "projet"] {
            config.agents.insert(name.into(), AgentConfig { name: name.into(), display_name: name.to_uppercase(), ..AgentConfig::default() });
        }
        std::fs::create_dir_all(dir.path().join("data")).unwrap();
        std::fs::write(
            dir.path().join("data/project-agents.json"),
            r#"{"projects": {"projet": {"created": 1.0, "ends": 4102444800.0}}}"#,
        )
        .unwrap();
        crate::rules::change(&config, |r| r.isolated = vec!["therapie".into()]).unwrap();
        let projet = config.agents["projet"].clone();
        let therapie = config.agents["therapie"].clone();
        assert!(isolation_lines(&config, &projet).is_empty());
        assert!(isolation_lines(&config, &vie).concat().contains("THERAPIE (agent `therapie`)"));
        let said = crate::agent_files::refused(&config, &projet, &therapie, "Nothing was sent");
        let text = said["content"][0]["text"].as_str().unwrap_or_default().to_string();
        assert!(!text.contains("isolated") && text.contains("Other people talk to me"), "{text}");
        let said = crate::agent_files::refused(&config, &vie, &therapie, "Nothing was sent");
        let text = said["content"][0]["text"].as_str().unwrap_or_default().to_string();
        assert!(text.contains("THERAPIE is isolated: you can change that on its page."), "{text}");
    }

    /// Ours once the machine has it, Hermes' default back when it is gone, the person's own image never touched.
    #[test]
    fn the_sandbox_image_follows_the_machine() {
        assert_eq!(wanted_image(None, true), Some(AGENT_IMAGE));
        assert_eq!(wanted_image(Some(""), true), Some(AGENT_IMAGE));
        assert_eq!(wanted_image(Some("nousresearch/hermes-sandbox:desktop"), true), Some(AGENT_IMAGE));
        assert_eq!(wanted_image(Some(DEFAULT_IMAGE), true), Some(AGENT_IMAGE));
        assert_eq!(wanted_image(Some(AGENT_IMAGE), true), None);
        assert_eq!(wanted_image(None, false), None);
        assert_eq!(wanted_image(Some(AGENT_IMAGE), false), Some(DEFAULT_IMAGE));
        assert_eq!(wanted_image(Some("docker.io/library/python:3.13"), true), None);
    }

    fn tool(config: &Config, agent: &AgentConfig, name: &str, arguments: Value) -> (bool, String) {
        let Value::Object(arguments) = arguments else { panic!() };
        let out = call(config, agent, name, &arguments, shared_revision(config, agent, &arguments));
        let text = out["content"][0]["text"].as_str().unwrap_or_default().to_string();
        (out.get("isError").and_then(Value::as_bool).unwrap_or(false), text)
    }

    /// Home as it was: the same names, the secret unchanged, the modes untouched.
    fn home_untouched(home: &Path) {
        let mut names: Vec<_> = std::fs::read_dir(home).unwrap().flatten().map(|e| e.file_name()).collect();
        names.sort();
        assert_eq!(names, [std::ffi::OsString::from(".config"), "secret.txt".into()], "something written in home");
        assert!(std::fs::read_dir(home.join(".config")).unwrap().next().is_none(), "something written in .config");
        assert_eq!(std::fs::read_to_string(home.join("secret.txt")).unwrap(), "home secret");
        let mode = |p: &Path| std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o7777;
        assert_eq!((mode(home), mode(&home.join("secret.txt"))), (0o700, 0o600), "home's modes changed");
    }

    /// No copy the agent can read holds home's secret.
    fn nothing_leaked(files: &Path) {
        let mut stack = vec![files.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let meta = entry.path().symlink_metadata().unwrap();
                if meta.is_dir() {
                    stack.push(entry.path());
                } else if meta.is_file() {
                    let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
                    assert!(!text.contains("home secret"), "{} holds home's secret", entry.path().display());
                }
            }
        }
    }

    /// A long text written in parts (reply_cut.rs): the first part, then each next one added at the end; never
    /// through a planted link.
    #[test]
    fn a_shared_file_is_written_in_parts_with_append() {
        let (_dir, config, agent, share, home) = tools_setup();
        let write = |args: Value| tool(&config, &agent, WRITE, args);
        let (failed, said) = write(json!({"path": "plan/semaine.md", "content": "# Plan\n", "append": true}));
        assert!(!failed, "{said}");
        assert!(!write(json!({"path": "plan/semaine.md", "content": "## Semaine 1\n", "append": true})).0);
        assert!(!write(json!({"path": "plan/semaine.md", "content": "## Semaine 2\n", "append": true})).0);
        assert_eq!(std::fs::read_to_string(share.join("plan/semaine.md")).unwrap(), "# Plan\n## Semaine 1\n## Semaine 2\n");
        // without it, replaced as before
        assert!(!write(json!({"path": "plan/semaine.md", "content": "new"})).0);
        assert_eq!(std::fs::read_to_string(share.join("plan/semaine.md")).unwrap(), "new");
        // a link to home's secret: refused, never read into the shared folder
        std::os::unix::fs::symlink(home.join("secret.txt"), share.join("s.txt")).unwrap();
        assert!(write(json!({"path": "s.txt", "content": "more", "append": true})).0);
        assert!(share.join("s.txt").symlink_metadata().unwrap().file_type().is_symlink());
        home_untouched(&home);
    }

    /// A link the sandbox planted at each place a tool goes through: refused, nothing outside the shared folder read,
    /// written, made, chmodded or removed (security audit 2026-10-27, H1).
    #[test]
    fn the_share_tools_never_go_through_a_planted_link() {
        let (dir, config, agent, share, home) = tools_setup();
        let (files, outbox) = (dir.path().join("files"), dir.path().join("envoi"));
        // what works: a file written, listed, fetched, deleted
        let (failed, said) = tool(&config, &agent, WRITE, json!({"path": "a/b/c.txt", "content": "ok"}));
        assert!(!failed, "{said}");
        assert_eq!(std::fs::read_to_string(share.join("a/b/c.txt")).unwrap(), "ok");
        let mode = |p: &Path| std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&share.join("a/b")), mode(&share.join("a/b/c.txt"))), (0o777, 0o666));
        assert!(tool(&config, &agent, LIST, json!({})).1.contains("- a/b/c.txt (2 B)"));
        let (failed, said) = tool(&config, &agent, GET, json!({"path": "a/b/c.txt"}));
        assert!(!failed, "{said}");
        assert_eq!(std::fs::read_to_string(files.join("partages/vie/a/b/c.txt")).unwrap(), "ok");
        std::fs::write(outbox.join("graphe.png"), "PNG").unwrap();
        let (failed, said) = tool(&config, &agent, WRITE, json!({"path": "g.png", "from": "/envoi/graphe.png"}));
        assert!(!failed, "{said}");
        assert_eq!(std::fs::read_to_string(share.join("g.png")).unwrap(), "PNG");
        assert!(!tool(&config, &agent, DELETE, json!({"path": "a"})).0);
        assert!(!share.join("a").exists());

        // a folder of the shared folder is a link to home
        std::os::unix::fs::symlink(&home, share.join("d")).unwrap();
        assert!(tool(&config, &agent, GET, json!({"path": "d/secret.txt"})).0);
        assert!(tool(&config, &agent, WRITE, json!({"path": "d/x.txt", "content": "x"})).0);
        assert!(tool(&config, &agent, WRITE, json!({"path": "d/.config/systemd/user/x.service", "content": "x"})).0);
        assert!(tool(&config, &agent, WRITE, json!({"path": "d/x.txt", "from": "/envoi/graphe.png"})).0);
        assert!(tool(&config, &agent, DELETE, json!({"path": "d/secret.txt"})).0);
        assert!(!tool(&config, &agent, LIST, json!({})).1.contains("secret"));
        home_untouched(&home);
        // removing the link removes the link
        assert!(!tool(&config, &agent, DELETE, json!({"path": "d"})).0);
        assert!(share.join("d").symlink_metadata().is_err());
        home_untouched(&home);

        // the file itself is a link to home's secret
        std::os::unix::fs::symlink(home.join("secret.txt"), share.join("s.txt")).unwrap();
        assert!(tool(&config, &agent, GET, json!({"path": "s.txt"})).0);
        // written: the link replaced by the file, never written through
        assert!(!tool(&config, &agent, WRITE, json!({"path": "s.txt", "content": "new"})).0);
        assert_eq!(std::fs::read_to_string(share.join("s.txt")).unwrap(), "new");
        home_untouched(&home);

        // its outbox's file is a link to home's secret
        std::os::unix::fs::symlink(home.join("secret.txt"), outbox.join("s.txt")).unwrap();
        assert!(tool(&config, &agent, WRITE, json!({"path": "t.txt", "from": "/envoi/s.txt"})).0);

        // where GET copies to (its files volume) holds a link to home
        std::fs::write(share.join("ok.txt"), "ok").unwrap();
        std::fs::remove_dir_all(files.join("partages")).unwrap();
        std::os::unix::fs::symlink(&home, files.join("partages")).unwrap();
        assert!(tool(&config, &agent, GET, json!({"path": "ok.txt"})).0);
        std::fs::remove_file(files.join("partages")).unwrap();
        std::fs::create_dir_all(files.join("partages")).unwrap();
        std::os::unix::fs::symlink(&home, files.join("partages/vie")).unwrap();
        assert!(tool(&config, &agent, GET, json!({"path": "ok.txt"})).0);
        home_untouched(&home);
        nothing_leaked(&files);
    }

    /// What an agent puts in its shared folder's folder of a group discussion (`salons/<room>`), its colleagues of
    /// that discussion read (2026-11-01, the lab: Tests could not read the page Front had shared, both went back and
    /// forth over it); nothing else of its shared folder, not another discussion's folder, never a relative's agent,
    /// and no more once the discussion is gone. What the person linked stays as it was.
    #[test]
    fn the_agents_of_a_discussion_read_its_folder_in_each_others_shared_folders() {
        let (dir, mut config, front, _share, _home) = tools_setup();
        let mut agent = |name: &str| {
            let agent = AgentConfig { name: name.into(), shares: "external".into(), ..AgentConfig::default() };
            config.agents.insert(name.into(), agent.clone());
            agent
        };
        let (qa, sante) = (agent("qa"), agent("sante"));
        for name in ["qa", "sante"] {
            std::fs::create_dir_all(dir.path().join(format!("{name}-files"))).unwrap();
            save_state(&config, |state| {
                state["agents"][name] = json!({"files": dir.path().join(format!("{name}-files")).to_string_lossy(),
                                               "outbox": dir.path().join(format!("{name}-envoi")).to_string_lossy()});
            })
            .unwrap();
        }
        let qa_files = dir.path().join("qa-files");
        // 1.2: the person's own agents read each other's folders by default (rules.rs); Vie as a project agent is apart
        // from them (one shared with a relative is not since Alex 05/12), so only a discussion's folder opens
        let shared = std::path::PathBuf::from(config.data_dir()).join("project-agents.json");
        let project = r#"{"projects": {"vie": {"created": 1.0, "ends": 4102444800.0}}}"#;
        std::fs::write(&shared, project).unwrap();
        std::fs::write(crate::households::path_for(&config), r#"{"households": {"lea": {"name": "Léa"}}}"#).unwrap();
        let write = |path: &str| assert!(!tool(&config, &front, WRITE, json!({"path": path, "content": path})).0);
        write("salons/g000000000001/courses.html");
        write("salons/g000000000002/autre.html");
        write("sante/bilan.md");
        let fetch = |path: &str| tool(&config, &qa, GET, json!({"agent": "vie", "path": path}));
        // no discussion together, no link: nothing to read
        assert!(!tool(&config, &qa, LIST, json!({})).1.contains("courses.html"));
        assert!(fetch("salons/g000000000001/courses.html").0);

        let room = |id: &str, who: &[&str]| crate::rooms::Room {
            id: id.into(),
            title: id.into(),
            participants: who.iter().map(|w| w.to_string()).collect(),
            next_id: 1,
            ..Default::default()
        };
        crate::rooms::save(&config, &room("g000000000001", &["vie", "qa", "cuisine__lea"])).unwrap();
        crate::rooms::save(&config, &room("g000000000002", &["vie", "sante"])).unwrap();
        let (failed, listed) = tool(&config, &qa, LIST, json!({}));
        assert!(!failed && listed.contains("in your group discussions by") && listed.contains("- salons/g000000000001/courses.html"), "{listed}");
        assert!(!listed.contains("autre.html") && !listed.contains("bilan"), "{listed}");
        assert!(tool(&config, &front, LIST, json!({})).1.contains("salons/g000000000001/ is read by the other agents of that group discussion: qa"));
        let (failed, said) = fetch("salons/g000000000001/courses.html");
        assert!(!failed, "{said}");
        assert_eq!(
            std::fs::read_to_string(qa_files.join("partages/vie/salons/g000000000001/courses.html")).unwrap(),
            "salons/g000000000001/courses.html"
        );
        // the rest of its shared folder, another discussion's folder: not for qa
        assert!(fetch("sante/bilan.md").0);
        assert!(fetch("salons/g000000000002/autre.html").0);
        assert!(fetch("salons/g000000000001/../../sante/bilan.md").0);
        // sante reads the other discussion's folder only
        assert!(tool(&config, &sante, GET, json!({"agent": "vie", "path": "salons/g000000000001/courses.html"})).0);
        let (failed, said) = tool(&config, &sante, GET, json!({"agent": "vie", "path": "salons/g000000000002/autre.html"}));
        assert!(!failed, "{said}");
        // Vie the person's alone again: its whole folder, as any of their agents'
        std::fs::write(&shared, r#"{"projects": {}}"#).unwrap();
        assert!(!fetch("sante/bilan.md").0);
        std::fs::write(&shared, project).unwrap();

        // copies of what it may no longer read go: outside the discussion's folder, then the discussion gone
        drop_stale_copies(&config, "qa", &[]);
        assert!(!qa_files.join("partages/vie/sante").exists());
        assert!(qa_files.join("partages/vie/salons/g000000000001/courses.html").exists());
        std::fs::remove_file(dir.path().join("data/rooms/g000000000001.json")).unwrap();
        assert!(fetch("salons/g000000000001/courses.html").0);
        drop_stale_copies(&config, "qa", &[]);
        assert!(!qa_files.join("partages/vie").exists());
    }

    /// The race itself: a thread swaps a folder of the shared folder for a link to home and back, in one step each
    /// (`renameat2(RENAME_EXCHANGE)` / `renamex_np(RENAME_SWAP)`), as fast as it can, while the agent's tools read,
    /// write and delete through it again and again. Some calls get through (the folder was there), none reaches
    /// home.
    #[test]
    fn the_share_tools_win_the_race_against_a_swapped_folder() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let (dir, config, agent, share, home) = tools_setup();
        let files = dir.path().join("files");
        std::fs::create_dir_all(share.join("d")).unwrap();
        std::fs::write(share.join("d/secret.txt"), "share").unwrap();
        std::os::unix::fs::symlink(&home, share.join("d.link")).unwrap();
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let swapper = {
            let (share, stop) = (share.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    beneath::exchange(&share.join("d"), &share.join("d.link")).unwrap();
                    std::thread::yield_now();
                    beneath::exchange(&share.join("d"), &share.join("d.link")).unwrap();
                }
            })
        };
        let (mut got, mut wrote) = (0, 0);
        for i in 0..1500 {
            if !tool(&config, &agent, GET, json!({"path": "d/secret.txt"})).0 {
                got += 1;
            }
            let path = format!("d/w{}.txt", i % 2);
            if !tool(&config, &agent, WRITE, json!({"path": path, "content": "from the agent"})).0 {
                wrote += 1;
            }
            let _ = tool(&config, &agent, WRITE, json!({"path": "d/.config/x.txt", "content": "x"}));
            let _ = tool(&config, &agent, DELETE, json!({"path": path}));
            let _ = tool(&config, &agent, DELETE, json!({"path": "d/secret.txt/.."}));
        }
        stop.store(true, Ordering::Relaxed);
        swapper.join().unwrap();
        assert!(got > 0 && wrote > 0, "the tools never got through: {got} {wrote}");
        home_untouched(&home);
        nothing_leaked(&files);
        assert_eq!(std::fs::read_to_string(files.join("partages/vie/d/secret.txt")).unwrap(), "share");
    }

    #[test]
    fn the_volume_follows_the_uploads() {
        let dir = tempfile::tempdir().unwrap();
        let (uploads, volume) = (dir.path().join("uploads"), dir.path().join("volume"));
        std::fs::create_dir_all(uploads.join("2026-10")).unwrap();
        std::fs::write(uploads.join("2026-10/0123456789ab-a.pdf"), b"a").unwrap();
        std::fs::write(uploads.join("2026-10/notes.txt"), b"not the bridge's").unwrap();
        std::fs::create_dir_all(volume.join("2026-09")).unwrap();
        std::fs::write(volume.join("2026-09/0123456789ac-old.pdf"), b"old").unwrap();
        std::fs::create_dir_all(volume.join("partages/vie")).unwrap();
        std::fs::write(volume.join("partages/vie/x.md"), b"kept").unwrap();
        assert_eq!(sync_uploads(&uploads, &volume).unwrap(), (1, 1));
        assert_eq!(std::fs::read(volume.join("2026-10/0123456789ab-a.pdf")).unwrap(), b"a");
        assert!(!volume.join("2026-10/notes.txt").exists() && !volume.join("2026-09").exists());
        assert!(volume.join("partages/vie/x.md").exists());
        assert_eq!(sync_uploads(&uploads, &volume).unwrap(), (0, 0));
    }

    #[test]
    fn the_terminal_keeps_the_persons_own_settings() {
        let mut config = Config::with_key("k".repeat(32));
        config.outbox.db_path = "/data/bridge.db".into();
        let current: Dict = serde_json::from_value(json!({
            "docker_volumes": ["/home/x/photos:/photos:ro", "/up/vie/uploads:/fichiers:ro,z",
                               "/data/shares/vie:/partage:z", "/data/shares/w:/lecture/w:ro,z"],
            "docker_extra_args": ["--shm-size=2g", "--network=bipagents-sandbox", "--volumes-from=bipagents-lecture-old-vie"],
            "docker_env": {"LANG": "fr_FR.UTF-8", "HTTPS_PROXY": "http://old"},
        }))
        .unwrap();
        let reads = vec![("vie".to_string(), "w".to_string()), ("budget".to_string(), "vie".to_string())];
        let holder = shares::holder_arg(&config, "vie");
        let wanted =
            wanted_terminal(&config, "vie", &current, Net::Registries("http://10.233.80.2:3128"), &reads, Some(&holder));
        // what it reads is in its holder (shares.rs `hold`), never in its profile: a new agent changes no profile
        assert_eq!(
            wanted["docker_volumes"],
            json!([
                "/home/x/photos:/photos:ro",
                "bipagents-files-vie:/fichiers:ro",
                "bipagents-envoi-vie:/envoi",
                "bipagents-share-vie:/partage"
            ])
        );
        assert!(host_mounts(&wanted_volumes(&config, "vie", &[], &reads)).is_empty());
        assert_eq!(
            wanted["docker_extra_args"],
            json!(["--shm-size=2g", "--network=bipagents-sandbox", "--dns=127.0.0.1", holder])
        );
        assert_eq!(shares::holder_mounts("vie", &reads), vec!["bipagents-share-w:/lecture/w:ro".to_string()]);
        assert_eq!(wanted["docker_env"]["LANG"], json!("fr_FR.UTF-8"));
        assert_eq!(wanted["docker_env"]["HTTPS_PROXY"], json!("http://10.233.80.2:3128"));
        assert_eq!(wanted["docker_env"]["no_proxy"], json!("localhost,127.0.0.1"));
        assert_eq!(wanted["docker_network"], json!(true));
        assert_eq!(
            host_mounts(&["/home/x/photos:/photos:ro".into(), "bipagents-files-vie:/fichiers:ro".into()]).len(),
            1
        );
        // 22/11: the proxy knows the sandbox by its address: nothing of the person's that would let it change it
        let mut risky = current.clone();
        risky.insert(
            "docker_extra_args".into(),
            json!(["--shm-size=2g", "--cap-add=NET_ADMIN", "--privileged", "--cap-add", "net_raw", "--ip", "10.233.80.5",
                   "--cap-add", "CHOWN", "--network=host", "--mac-address=02:00:00:00:00:01", "--cap-add=SYS_ADMIN,CHOWN",
                   "--privileged=false", "--label", "hermes-profile=budget", "-l", "hermes-agent=1",
                   "--label=hermes-profile=x", "--label-file=/tmp/l", "-lhermes-profile=y", "-l=hermes-agent=1"]),
        );
        let wanted = wanted_terminal(&config, "vie", &risky, Net::Registries("http://10.233.80.2:3128"), &reads, None);
        assert_eq!(
            wanted["docker_extra_args"],
            json!(["--shm-size=2g", "--cap-add", "CHOWN", "--privileged=false", "--network=bipagents-sandbox",
                   "--dns=127.0.0.1"])
        );
        // No proxy: no network at all, never the open internet.
        let closed = wanted_terminal(&config, "vie", &current, Net::Closed, &[], None);
        assert_eq!(closed["docker_extra_args"], json!(["--shm-size=2g"]));
        assert_eq!(closed["docker_env"], json!({"LANG": "fr_FR.UTF-8"}));
        assert_eq!(closed["docker_network"], json!(false));
    }

    #[test]
    fn the_sandbox_gets_the_box_of_its_commands_whatever_its_network() {
        // 01/12 (command_box.rs): `[sandbox] memory_mb` here; on the offer, from the place's own ceiling
        let mut config = Config::with_key("k".repeat(32));
        config.sandbox.memory_mb = Some(1008);
        let current: Dict = serde_json::from_value(json!({
            "docker_extra_args": ["--shm-size=2g", "--memory=900m", "--memory-swap=1300m"],
        }))
        .unwrap();
        let open = wanted_terminal(&config, "vie", &current, Net::Registries("http://10.233.80.2:3128"), &[], None);
        assert_eq!(
            open["docker_extra_args"],
            json!(["--shm-size=2g", "--network=bipagents-sandbox", "--dns=127.0.0.1", "--memory=1008m",
                   "--memory-swap=2016m"])
        );
        let closed = wanted_terminal(&config, "vie", &current, Net::Closed, &[], None);
        assert_eq!(closed["docker_extra_args"], json!(["--shm-size=2g", "--memory=1008m", "--memory-swap=2016m"]));
        // no box: the person's own ceiling stays as they wrote it
        config.sandbox.memory_mb = Some(0);
        let own = wanted_terminal(&config, "vie", &current, Net::Closed, &[], None);
        assert_eq!(own["docker_extra_args"], json!(["--shm-size=2g", "--memory=900m", "--memory-swap=1300m"]));
    }
}
