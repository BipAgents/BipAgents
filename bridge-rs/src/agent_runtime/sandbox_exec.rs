//! Universal sandboxed terminal execution for the native Rust agent runtime (Condition 8):
//!
//! - **Linux / aibox**: Podman container (`--rm --init --name hermes-<8hex> --label hermes-agent=1
//!   --cap-drop=ALL --security-opt=no-new-privileges`), mounting workspace + shared folders (`shares`),
//!   with dynamic `TZ` (patch 0008) and OOM / `seat-agent` kill detection (patch 0031).
//!   Never falls back to host `sh` on the offer or any sandboxed/isolated place.
//! - **macOS (sans Docker)**: Native Apple Seatbelt (`/usr/bin/sandbox-exec -p <profile>`) confining
//!   reads & writes strictly to the agent's workspace, a dedicated per-agent temp directory, and
//!   explicitly authorized shared folders (`shares`), while explicitly denying access to `~/.hermes`,
//!   `~/.config/bipagents`, `~/.ssh`, `~/.aws`, `~/.gnupg`, `~/Library/Keychains`, and `vault/`.
//! - **Expert unsandboxed mode (`[hermes] expert_unsandboxed = true`)**: ONLY allowed on unlinked
//!   self-hosted computers. Every risky command triggers an explicit
//!   fail-closed `approval.request` (`pattern_key: "terminal_unsandboxed"`) before running.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};
use tokio::process::Command;

use crate::config::Config;

use super::profile::LoadedProfile;

const MEMORY_STOPPED_NOTE: &str = "\n[System: Only that command was stopped because the place ran out of memory. \
    Do not retry the same heavy command; tell the user briefly and propose a lighter approach.]";

pub(super) const COMMAND_DENIED: &str = "La personne a refusé cette commande.";

pub type ApprovalCallback =
    Box<dyn FnOnce(String, String) -> Pin<Box<dyn Future<Output = bool> + Send>> + Send>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxMode {
    Podman,
    MacSeatbelt,
    ExpertUnsandboxed,
}

/// Detects an installed container runtime binary (`podman` preferred, then `docker`) on PATH or standard paths.
pub fn detect_container_binary() -> Option<String> {
    for candidate in ["podman", "docker"] {
        if let Ok(path_env) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_env) {
                let p = dir.join(candidate);
                if p.is_file() {
                    return Some(candidate.to_string());
                }
            }
        }
        for fixed in ["/usr/bin", "/usr/local/bin", "/opt/homebrew/bin"] {
            if Path::new(fixed).join(candidate).is_file() {
                return Some(format!("{fixed}/{candidate}"));
            }
        }
    }
    None
}

/// Checks whether a container sandbox runtime (`podman` or `docker`) is installed AND the configured sandbox image
/// is available locally. Never pull an image to answer a capability query.
async fn container_sandbox_available(binary: &str, image: &str) -> bool {
    if binary.trim().is_empty() || image.trim().is_empty() {
        return false;
    }
    let args: &[&str] = if is_docker(binary) {
        &["image", "inspect", image]
    } else {
        &["image", "exists", image]
    };
    let mut cmd = Command::new(binary);
    cmd.kill_on_drop(true).args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    matches!(tokio::time::timeout(Duration::from_secs(5), cmd.status()).await, Ok(Ok(s)) if s.success())
}

/// Probe once on each new profile, including when a container backend is explicitly
/// configured. A missing image must never enable local execution in cohabitation.
pub(crate) async fn prepare_coexist_sandbox(profile: &LoadedProfile) {
    if !profile.coexist_hermes {
        return;
    }
    let spec = &profile.terminal;
    spec.sandbox_available.get_or_init(|| async {
        match spec.backend.trim().to_ascii_lowercase().as_str() {
            "" | "local" if cfg!(target_os = "macos") => Path::new("/usr/bin/sandbox-exec").is_file(),
            "" | "local" | "docker" | "podman" => {
                container_sandbox_available(&spec.docker_binary, &spec.docker_image).await
            }
            _ => false,
        }
    }).await;
}

/// Skill guides can be read without a shell. Commands require an available mode.
pub async fn resolve_sandbox_mode(config: &Config, profile: &LoadedProfile) -> Result<SandboxMode, String> {
    available_sandbox_mode(config, profile).await?.ok_or_else(|| {
        "terminal: an isolated workspace is required (install Podman and run bipagents update)".into()
    })
}

/// Profiles outlive linking and unlinking. Cache only the legacy image probe,
/// never permission to use the host or the result of a linked computer's probe.
pub(super) async fn available_sandbox_mode(config: &Config, profile: &LoadedProfile) -> Result<Option<SandboxMode>, String> {
    let spec = &profile.terminal;
    let backend = spec.backend.trim().to_ascii_lowercase();
    if !matches!(backend.as_str(), "" | "local" | "docker" | "podman") {
        return Err(format!("terminal: unknown backend `{backend}` (refused fail-closed)"));
    }
    let wants_container = matches!(backend.as_str(), "docker" | "podman");
    let sandbox = if cfg!(target_os = "macos") && !wants_container {
        SandboxMode::MacSeatbelt
    } else {
        SandboxMode::Podman
    };
    if profile.coexist_hermes {
        prepare_coexist_sandbox(profile).await;
        return Ok((!profile.coexist_without_sandbox()).then_some(sandbox));
    }
    if config.cloud || crate::handover::on_offer() || profile.sandboxed || profile.isolated {
        return Ok(Some(sandbox));
    }
    let linked = || crate::home_link::requires_sandbox(Path::new(&config.data_dir()));
    if linked() {
        let ready = sandbox == SandboxMode::MacSeatbelt
            || container_sandbox_available(&spec.docker_binary, &spec.docker_image).await;
        return Ok(ready.then_some(sandbox));
    }
    if !wants_container && config.hermes.expert_unsandboxed {
        return Ok(Some(SandboxMode::ExpertUnsandboxed));
    }
    // Preserve 1.2 personal disk tools on unlinked Linux computers without a local image.
    let had_12_disk_tools = profile.enabled_toolsets.iter().any(|t| t.starts_with("hermes-"));
    if !wants_container && sandbox == SandboxMode::Podman && !profile.is_family_or_project && had_12_disk_tools {
        let ready = spec.sandbox_available.get_or_init(|| {
            container_sandbox_available(&spec.docker_binary, &spec.docker_image)
        }).await;
        if !ready {
            // Linking may have completed during the image probe.
            return Ok((!linked()).then_some(SandboxMode::ExpertUnsandboxed));
        }
    }
    Ok(Some(sandbox))
}

/// Only resolve literal delete targets. A path through a symlink, an expansion,
/// or a path whose working directory has been changed is not a workspace proof.
fn in_workspace(workspace: &Path, target: &str) -> bool {
    if target.is_empty() || target.starts_with('~') || target.contains(['$', '`', '*', '?', '[', '{', '\\']) {
        return false;
    }
    let path = Path::new(target);
    let rel = if path.is_absolute() {
        let Ok(rel) = path.strip_prefix(workspace) else { return false };
        rel
    } else {
        path
    };
    if rel.file_name().is_none() {
        return false;
    }
    let mut at = workspace.to_path_buf();
    for component in rel.components() {
        match component {
            std::path::Component::Normal(name) => at.push(name),
            std::path::Component::CurDir => continue,
            _ => return false,
        }
        match at.symlink_metadata() {
            Ok(meta) if meta.is_symlink() => return false,
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return false,
            _ => {}
        }
    }
    true
}

static CHDIR: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(
        r"(?:^|[\n;|&(])\s*(?:cd|pushd)\s|\bchdir\s*\("
    ).expect("changes cwd"));

/// The same action check for local shell, Python and JavaScript. The source of a
/// snippet is checked, not the name of its interpreter. This check is an approval
/// aid for local profiles, not an isolation boundary for arbitrary programs.
pub fn is_risky_command(source: &str, workspace: &Path) -> bool {
    risks_other_actions(source, workspace) || risks_deletion(source, |target| in_workspace(workspace, target))
}

fn risks_other_actions(source: &str, workspace: &Path) -> bool {
    static FIND_DELETE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(||
        regex::Regex::new(r"(?i)\bfind\b[^;\n]*\s-delete\b").expect("find delete"));
    sensitive_action(source) || FIND_DELETE.is_match(source) || risks_host_changes(source, workspace, CHDIR.is_match(source))
}

// A file caption must never hide a concurrent upload, payment or other sensitive operation.
pub(crate) fn sensitive_action(source: &str) -> bool {
    use regex::Regex;
    use std::sync::LazyLock;
    static SENSITIVE: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r"(?ix)(?:^|[\n;|&(`])\s*(?:(?:\w+=\S+|exec|command|env|then|do)\s+)*(?:/[^\s;|&]*/)?
            (?:sudo|doas|mkfs|diskutil|shutdown|reboot|shred|sendmail|mailx?|scp|sftp)(?:\s|$|[;|&])
        |(?:^|/)(?:\.ssh|\.aws|\.gnupg)/|\b(?:vault\.key|vault\.json|auth\.json|bridge\.toml)\b
        |\bgit\s+(?:push|clean|reset\s+--hard)\b
        |\b(?:sendmail|send_message|sendMail|send_email|publish|charge|checkout|pay|delete|post|put|patch)\s*\(
        |\b(?:fetch|urlopen|request)\s*\([^;]*(?:body|data|method)\s*[:=]
        |\b(?:eval|exec|system|popen|execsync|execfile)\s*\(|\bsubprocess\."
    ).expect("local sensitive actions"));
    static UPLOAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r"\b(?:curl|wget)\b[^;|\n]*?\s(?:-[a-zA-Z]*[dFT]|--(?:data|form|upload-file|post|json)\b|(?:-X\s*|--(?:request|method)[=\s]+)(?i:POST|PUT|DELETE|PATCH))"
    ).expect("sends data"));
    SENSITIVE.is_match(source) || UPLOAD.is_match(source)
}

/// Additional host-only guard for unresolved shell expansions and indirect
/// calls. Never use this heuristic inside Podman or Seatbelt.
fn risks_deletion(source: &str, private: impl Fn(&str) -> bool) -> bool {
    use regex::Regex;
    use std::sync::LazyLock;
    static DELETE: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r"(?i)\b(?:remove|rmtree|removedirs|rmdir|rm|unlink|rmSync|unlinkSync|rmdirSync)\s*\(\s*"
    ).expect("delete call"));
    static LITERAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r#"^(?:'([^'\\]+)'|"([^"\\]+)")\s*[,)]"#
    ).expect("literal argument"));
    static SHELL_DELETE: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r"(?:^|[\s;/|&(`])(?:rm|unlink|rmdir)\s+([^;|&\n)`]*)"
    ).expect("delete command"));
    for call in DELETE.find_iter(source) {
        let rest = &source[call.end()..];
        if call.as_str().starts_with("remove") && (rest.starts_with(')') ||
            rest.split_once(')').is_some_and(|(arg, _)| arg.parse::<i64>().is_ok())) { continue; }
        let Some(arg) = LITERAL.captures(rest) else { return true };
        let Some(path) = arg.get(1).or_else(|| arg.get(2)) else { return true };
        if CHDIR.is_match(source) || !private(path.as_str()) {
            return true;
        }
    }
    for deletion in SHELL_DELETE.captures_iter(source) {
        let Some(args) = shlex::split(&deletion[1]) else { return true };
        let mut targets = args.iter().skip_while(|arg| arg.starts_with('-')).peekable();
        if CHDIR.is_match(source) || targets.peek().is_none() || targets.any(|t| !private(t)) {
            return true;
        }
    }
    false
}

fn risks_host_changes(source: &str, workspace: &Path, changes_dir: bool) -> bool {
    use regex::Regex;
    use std::sync::LazyLock;
    // Match an invocation, not the name of a directory or a word in a filename.
    // In particular, reading a Hermes memory is not a request to modify Hermes.
    static HOST_ACTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r#"(?ix)(?:^|[\n;|&(`]|\s-c\s+["'])\s*(?:(?:\w+=\S+|exec|command|env|then|do|nohup)\s+)*(?:/[^\s;|&]*/)?
            (?:(?:kill|killall|pkill|killall5|fuser\s+-k|chmod|chown|chgrp|setfacl|chattr|wipefs|fdisk|parted|mount|umount|poweroff|halt|mkfs(?:\.\w+)?)
            |(?:systemctl|service|launchctl|hermes)\s+[^;|&\n]*?\b(?:start|stop|restart|try-restart|reload|reload-or-restart|kill|disable|enable|mask|kickstart|bootout|unload|update|upgrade|uninstall|reset|setup|install|set|delete)
            |(?:podman|docker)\s+[^;|&\n]*?\b(?:rm|rmi|stop|kill|restart|prune|pause|reset|update)
            |xargs\s+[^;|&\n]*?\b(?:rm|unlink|rmdir|kill|pkill|sh|bash)
            )(?:\s|$|[;|&)"'])
        |\b(?:curl|wget)\b[^;\n]*\|\s*(?:/[^\s|]+/)?(?:ba|da|z|k)?sh\b
        |\b(?:ba|da|z|k)?sh\s+[^;\n]*(?:[$<]\(|`)\s*(?:curl|wget)\b
        |\b(?:kill|killpg|terminate|chmod|chown|fchmod|fchown|spawn|spawnSync|execFileSync|execv\w*)\s*\(
        |\b(?:sqlite3|execute(?:script|many)?\s*\()[^\n]*\b(?:delete|insert|replace|update|drop|alter|vacuum|attach|create)\b"#
    ).expect("process control, permissions, downloaded code and database changes"));
    // Changes to a person's files need confirmation even if the command isn't
    // called 'rm'. For copies, check the destination, not a read-only source.
    static TRANSFER: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r#"(?:^|[\n;|&(`]|\s-c\s+["'])\s*(?:(?:\w+=\S+|exec|command|env|then|do)\s+)*(?:/[^\s;|&]*/)?(mv|cp|install|ln|mkdir|touch|mkfifo|tee|truncate|dd|sed|perl|curl|wget)\s+([^;|&\n`]*)"#
    ).expect("file operations"));
    static WRITE_TO: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r#"(?:>>?|\bof=)\s*(?:"([^"]+)"|'([^']+)'|([^\s;|&><()]+))"#
    ).expect("redirections"));
    static CODE_WRITE: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r#"(?ix)\b(?:writeFile(?:Sync)?|appendFile(?:Sync)?|createWriteStream|truncate(?:Sync)?|rename(?:Sync)?|replace|move|write_text|write_bytes|touch|mkdir(?:Sync)?|makedirs|(?:sym)?link(?:Sync)?|symlink_to|hardlink_to)\s*\(
        |\bopen(?:Sync)?\s*\([^;\n]*?,\s*(?:mode\s*=\s*)?["'][rwaxbt+]*[wax+]
        |\bos\.open\s*\([^\n]*\bO_(?:WRONLY|RDWR|CREAT|TRUNC|APPEND)\b"#
    ).expect("Python and JavaScript writes"));
    static PRIVATE_TARGET: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r#"(?ix)\.(?:hermes|bashrc|bash_profile|zshrc|zprofile|profile|config/bipagents)\b|\bHERMES_HOME\b|/(?:etc|dev|proc|sys)/"#
    ).expect("Hermes and system files"));
    static CODE_COPY: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r"(?i)\bcopy(?:FileSync|File|2)?\s*\("
    ).expect("Python and JavaScript copies"));
    static COPY_DEST: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r#"^\s*(?:'[^'\\]+'|"[^"\\]+")\s*,\s*(?:'([^'\\]+)'|"([^"\\]+)")\s*[,)]"#
    ).expect("literal copy destination"));
    let external = |target: &str| {
        let dir = Path::new(target);
        target != "/dev/null"
            && ((changes_dir && dir.is_relative())
                || (dir != Path::new(".") && dir != workspace && !in_workspace(workspace, target)))
    };
    if HOST_ACTION.is_match(source) {
        return true;
    }
    if changes_dir || PRIVATE_TARGET.is_match(source) {
        if CODE_WRITE.is_match(source) {
            return true;
        }
        for call in CODE_COPY.find_iter(source) {
            let Some(dest) = COPY_DEST.captures(&source[call.end()..]) else { return true };
            if dest.iter().skip(1).flatten().any(|path| external(path.as_str())) {
                return true;
            }
        }
    }
    if WRITE_TO.captures_iter(source).any(|cap| {
        cap.iter().skip(1).flatten().any(|target| external(target.as_str()))
    }) {
        return true;
    }
    for op in TRANSFER.captures_iter(source) {
        let Some(args) = shlex::split(&op[2]) else { return true };
        let paths = || args.iter().map(String::as_str).filter(|s| !s.starts_with('-') && !s.contains('>'));
        let risky = match &op[1] {
            "dd" => args.iter().any(|arg| arg.strip_prefix("of=").is_some_and(external)),
            "sed" | "perl" => args.iter().any(|arg| arg.starts_with("-i") || arg.starts_with("--in-place"))
                && paths().skip(1).any(external),
            "curl" | "wget" => args.windows(2).any(|pair| matches!(pair[0].as_str(), "-o" | "-O" | "--output" | "--output-document") && external(&pair[1])),
            "cp" | "install" | "mv" | "ln" => {
                let target = args.iter().enumerate().find_map(|(i, arg)| match arg.as_str() {
                    "-t" | "--target-directory" => args.get(i + 1).map(String::as_str),
                    name => name.strip_prefix("--target-directory=").or_else(|| name.strip_prefix("-t")),
                });
                let implicit_dir = &op[1] == "ln" && paths().count() == 1;
                target.or_else(|| if implicit_dir { Some(".") } else { paths().next_back() }).is_some_and(external)
                    || (&op[1] == "mv" && paths().any(external))
            }
            _ => paths().any(external),
        };
        if risky {
            return true;
        }
    }
    false
}

fn sbpl_escape(path: &Path) -> String {
    let s = path.to_string_lossy();
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Extracts `(host_path, read_only)` shared folder mounts from `profile.terminal.docker_volumes`
/// (e.g. `"/Users/alice/Docs:/partage/Docs:rw"` or `"/Users/alice/Ref:/lecture/Ref:ro"`).
pub fn shared_folder_mounts(profile: &LoadedProfile) -> Vec<(PathBuf, bool)> {
    mounts_of(&profile.terminal.docker_volumes)
}

pub(super) fn mounts_of(volumes: &[String]) -> Vec<(PathBuf, bool)> {
    let mut mounts = Vec::new();
    for spec in volumes {
        let parts: Vec<&str> = spec.split(':').collect();
        if parts.len() < 2 {
            continue;
        }
        let host = PathBuf::from(parts[0]);
        let container = parts[1];
        let ro = parts.get(2).is_some_and(|opts| opts.split(',').any(|o| o == "ro"))
            || Path::new(container).starts_with("/lecture") || Path::new(container).starts_with("/fichiers");
        if host.is_absolute() && !host.as_os_str().is_empty() {
            mounts.push((host, ro));
        }
    }
    mounts
}

/// Never reachable from a sandbox, whatever the working folder.
pub(super) fn sensitive_dirs(home: &Path) -> Vec<PathBuf> {
    [".ssh", ".aws", ".gnupg", ".hermes", ".config/bipagents", ".local/share/hermes-bridge", ".local/share/bipagents",
     "Library/Keychains"].map(|dir| home.join(dir)).into()
}

/// Builds a strict Apple Seatbelt (SBPL v1) profile for macOS without Docker/VM:
/// - Default deny;
/// - Read-only access to minimal system toolchains (`/usr`, `/bin`, `/sbin`, `/System`, `/Library`, `/opt/homebrew`);
/// - Full writes in workspace, `own` (the folders mounted in it) and agent_tmp, creation only on other writable shares;
/// - Read-only access to ro shared folders (`/lecture/...`);
/// - Explicit deny on sensitive personal/BipAgents paths (`~/.hermes`, `~/.config/bipagents`, `~/.ssh`, Keychain, `vault`).
///
/// `canon_ws` and `agent_tmp`: where the open folders really are. Never resolved again here: a link swapped in
/// meanwhile would open its target to the agent.
pub fn build_macos_seatbelt_profile(
    workspace: &Path,
    canon_ws: &Path,
    agent_tmp: &Path,
    shares: &[(PathBuf, bool)],
    own: &[PathBuf],
    allow_network: bool,
) -> String {
    let home = PathBuf::from(crate::py::expanduser("~"));

    let mut sb = String::from(
        "(version 1)\n\
         (deny default)\n\
         (allow process-exec process-fork)\n\
         (allow signal (target same-sandbox))\n\
         (allow sysctl-read)\n\
         (allow mach-lookup (global-name \"com.apple.system.logger\") (global-name \"com.apple.CoreServices.coreservicesd\"))\n\
         (allow file-write* (literal \"/dev/null\"))\n\
         (allow file-read*\n\
           (literal \"/\")\n\
           (literal \"/dev/null\")\n\
           (literal \"/dev/urandom\")\n\
           (literal \"/dev/random\")\n\
           (literal \"/dev/tty\")\n\
           (literal \"/private/var/select/sh\")\n\
           (subpath \"/usr\")\n\
           (subpath \"/bin\")\n\
           (subpath \"/sbin\")\n\
           (subpath \"/System\")\n\
           (subpath \"/Library\")\n\
           (subpath \"/opt/homebrew\")\n\
           (subpath \"/private/var/db\")\n\
           (subpath \"/private/etc/ssl\"))\n",
    );

    // The folder a sandbox may write in stays itself: removed, renamed or made again as a link, it would open the
    // link's target at the next command (a container's is a mount point, already safe from that).
    let keep = |dir: &Path| format!("(deny file-write-create file-write-unlink (literal \"{}\"))\n", sbpl_escape(dir));
    // Allow workspace & dedicated temp dir. `workspace` itself is only read: a link of the person's leads to `canon_ws`.
    sb.push_str(&format!(
        "(allow file-read* (literal \"{}\"))\n(allow file-read* file-write*\n  (subpath \"{}\")\n  (subpath \"{}\"))\n",
        sbpl_escape(workspace),
        sbpl_escape(canon_ws),
        sbpl_escape(agent_tmp),
    ));
    let mut kept = keep(canon_ws);

    // Shared folders authorized by the person (`shares.rs`).
    // Apply read-only rules last when a read-only child overlaps a share.
    let mut shares: Vec<_> = shares.iter().collect();
    shares.sort_by_key(|(path, read_only)| (*read_only, own.contains(path)));
    for (path, read_only) in shares {
        let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.clone());
        let paths = format!("(subpath \"{}\") (subpath \"{}\")", sbpl_escape(path), sbpl_escape(&canon));
        sb.push_str(&format!("(allow file-read* {paths})\n(deny file-write* {paths})\n"));
        if !read_only {
            let write = if own.contains(path) { "file-write*" } else { "file-write-create" };
            sb.push_str(&format!("(allow {write} {paths})\n"));
            kept.push_str(&keep(&canon));
        }
    }

    sb.push_str(&kept); // after every folder allowed: the last rule that matches decides

    // Explicit defense-in-depth deny on credentials & BipAgents control directories.
    let sensitive = sensitive_dirs(&home);
    for dir in &sensitive {
        // Never deny if the workspace itself was intentionally placed under `.hermes/profiles/<agent>/workspace`
        if !canon_ws.starts_with(dir) {
            sb.push_str(&format!("(deny file-read* file-write* (subpath \"{}\"))\n", sbpl_escape(dir)));
        }
    }
    // Even when workspace is inside `~/.hermes/profiles/<agent>/workspace`, explicitly deny sibling vault / env / auth!
    if let Some(prof_parent) = canon_ws.parent() {
        for secret_file in ["vault", ".env", "auth.json", "state.db"] {
            let p = prof_parent.join(secret_file);
            sb.push_str(&format!("(deny file-read* file-write* (subpath \"{}\"))\n", sbpl_escape(&p)));
        }
    }

    if allow_network {
        sb.push_str("(allow network-outbound)\n");
    }
    sb
}

/// Deterministic persistent Podman container name for `profile` matching `place_check.py::OUR_CONTAINERS`
/// (`hermes-[0-9a-f]{8}`, Claude Re-measurement #7).
pub fn persistent_container_name(profile: &LoadedProfile) -> String {
    use ring::digest::{digest, SHA256};
    // A changed workspace needs a fresh mount after switching to cohabitation.
    let root = if profile.coexist_hermes { &profile.terminal.cwd } else { &profile.profile_dir };
    let key = format!("{}:{}", profile.agent_name, root.to_string_lossy());
    let h = digest(&SHA256, key.as_bytes());
    let hex: String = h.as_ref().iter().take(4).map(|b| format!("{b:02x}")).collect();
    format!("hermes-{hex}")
}

/// An agent's name as a container label value and inside a Go template string (agent names are plain already).
fn profile_label(agent: &str) -> String {
    agent.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')).collect()
}

fn is_docker(binary: &str) -> bool {
    Path::new(binary).file_name().is_some_and(|n| n.eq_ignore_ascii_case("docker"))
}

// Serialize only lifecycle operations, never the command itself. process_manage
// must be able to interrupt a running command. Separate agents can start together.
async fn lifecycle_lock(name: &str) -> tokio::sync::OwnedMutexGuard<()> {
    use std::collections::HashMap;
    use std::sync::{Arc, LazyLock, Mutex, Weak};
    type Lock = tokio::sync::Mutex<()>;
    static LOCKS: LazyLock<Mutex<HashMap<String, Weak<Lock>>>> = LazyLock::new(Mutex::default);
    let lock = {
        let mut locks = LOCKS.lock().unwrap_or_else(|e| e.into_inner());
        locks.retain(|_, entry| entry.strong_count() > 0);
        let entry = locks.entry(name.to_owned()).or_default();
        entry.upgrade().unwrap_or_else(|| {
            let lock = Arc::new(Lock::new(()));
            *entry = Arc::downgrade(&lock);
            lock
        })
    };
    lock.lock_owned().await
}

// Use the immutable ID for exec and cleanup, so a late timeout or OOM from an
// earlier command can never remove the replacement that now owns its name.
// Never cut on the way (a slow machine, a turn stopped): it ends by itself. Killed half way, Podman keeps the name of a
// container whose storage is gone, and none can be made under it again (23/12, Wellness without a workspace since 1.3).
async fn remove_locked(bin: &str, target: &str) -> Result<(), String> {
    let mut cmd = Command::new(bin);
    cmd.args(["rm", "-f"]);
    if !is_docker(bin) {
        // Podman otherwise waits 10s for old containers ignoring TERM. Docker
        // sends KILL immediately with -f and doesn't accept the -t switch.
        cmd.args(["-t", "0"]);
    }
    cmd.arg(target);
    let removal = tokio::spawn(async move { cmd.output().await }); // of its own: its output is read to the end too
    let out = tokio::time::timeout(Duration::from_secs(10), removal)
        .await
        .map_err(|_| "sandbox removal timed out".to_string())?
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("sandbox removal failed: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

pub(super) async fn remove_container(profile: &LoadedProfile, instance: Option<&str>) -> Result<(), String> {
    let name = persistent_container_name(profile);
    let _guard = lifecycle_lock(&name).await;
    remove_locked(&profile.terminal.docker_binary, instance.unwrap_or(&name)).await
}

async fn refresh_skills(profile: &LoadedProfile) -> Result<(PathBuf, String), String> {
    let p = profile.clone();
    tokio::task::spawn_blocking(move || super::skill_files::refresh(&p)).await
        .map_err(|e| e.to_string())?.map_err(|e| format!("terminal: preparing skills failed: {e}"))
}

fn has_workspace_mount(profile: &LoadedProfile) -> bool {
    profile.terminal.docker_volumes.iter().any(|v| super::profile::mounts_at(v, "/workspace"))
}

fn overlaps_mount(profile: &LoadedProfile, target: &Path) -> bool {
    profile.terminal.docker_volumes.iter().any(|spec| {
        spec.split(':').nth(1).is_some_and(|mount| target.starts_with(mount) || Path::new(mount).starts_with(target))
    })
}

/// The folders the person mounted writable in the workspace: the agent's own (`Volume::own`).
fn own_folders(profile: &LoadedProfile) -> impl Iterator<Item = super::file_change::Volume<'_>> {
    profile.terminal.docker_volumes.iter().filter_map(|s| super::file_change::Volume::parse(s).ok()).filter(|v| v.own())
}

/// `path` is in one of them or holds one, by its name in the sandbox or, for Seatbelt, on the computer.
fn touches_own_folder(profile: &LoadedProfile, path: &str) -> bool {
    let path = Path::new("/workspace").join(path);
    own_folders(profile).any(|v| [v.target, Path::new(v.source)].iter().any(|d| path.starts_with(d) || d.starts_with(&path)))
}

/// A label changes an entire tree, but cleanup concerns only the files
/// named. An unrelated mount or a pre-existing Hermes installation does
/// not change the ownership of a sibling draft.
pub(super) fn private_targets(profile: &LoadedProfile, root: &crate::beneath::Dir, paths: &[PathBuf]) -> bool {
    let cwd = &profile.terminal.cwd;
    let expected = if profile.coexist_hermes {
        super::profile::coexist_workspace(&profile.data_dir, &profile.agent_name)
    } else {
        profile.profile_dir.join("workspace")
    };
    if *cwd != expected || !cwd.is_absolute() || root.real_path().as_ref().ok() != Some(cwd)
        || cwd.to_str().is_none_or(|s| s.contains(':'))
        || std::env::var_os("HOME").is_some_and(|h| Path::new(&h).starts_with(cwd))
        || !root.stat_self().is_ok_and(|st| st.uid == unsafe { libc::geteuid() }) {
        return false;
    }
    let mounts = if cfg!(target_os = "linux") {
        let Ok(m) = std::fs::read("/proc/self/mountinfo") else { return false };
        m
    } else { Vec::new() };
    let shares = shared_folder_mounts(profile);
    paths.iter().all(|rel| {
        let path = cwd.join(rel);
        let protected = |dir: &Path| {
            let at = dir.canonicalize().unwrap_or_else(|_| dir.to_owned());
            path.starts_with(&at) || at.starts_with(&path)
        };
        !overlaps_mount(profile, &Path::new("/workspace").join(rel))
            && !shares.iter().any(|(dir, _)| protected(dir))
            && !profile.read_only_paths.iter().any(|dir| protected(dir))
            && !workspace_contains_mount(&path, &mounts)
            && !path.ancestors().skip(1).take_while(|p| p.starts_with(cwd)).any(|parent| {
                let field = mount_field(parent);
                mounts.split(|&b| b == b'\n').any(|line| line.split(|&b| b == b' ').nth(4) == Some(field.as_bytes()))
            })
    })
}

fn mount_field(path: &Path) -> String {
    path.to_string_lossy().replace('\\', r"\134").replace(' ', r"\040")
        .replace('\t', r"\011").replace('\n', r"\012")
}

pub(super) fn needs_file_approval(config: &Config, profile: &LoadedProfile, root: &crate::beneath::Dir,
                                 mode: SandboxMode, source: &str, removal: Option<&super::work_files::Removal>) -> bool {
    let targets = removal.map(|op| op.targets.iter().cloned().map(super::work_files::Operand::remove).collect())
        .unwrap_or_else(|| super::work_files::collect_operands(&profile.terminal.cwd, source, mode == SandboxMode::ExpertUnsandboxed));
    let space = super::work_files::FileSpace { config, agent: &profile.agent_name, cwd: &profile.terminal.cwd,
        volumes: &profile.terminal.docker_volumes };
    space.resolve(targets).iter().any(|op| {
        if let Some(dest) = &op.moved_to {
            // Moving within a private tree keeps the original. The destination
            // still gets its own overwrite check, including links and mounts.
            let private = |p: &str| !p.contains(['$', '`', '*', '?', '['])
                && (super::work_files::relative(space.cwd, p).is_some_and(|rel| {
                    super::work_files::private_output(profile, root, &rel)
                }) || (mode != SandboxMode::ExpertUnsandboxed && !p.contains("..") && touches_own_folder(profile, p)));
            if (private(&op.path) && private(dest)) || (space.own_outbox(Path::new(&op.path))
                && space.own_outbox(Path::new(dest)) && !dest.contains(['$', '`', '*', '?', '['])
                && !Path::new(dest).components().any(|c| c == std::path::Component::ParentDir)) {
                return false;
            }
        }
        protected_operand(&space, profile, root, mode, op)
    })
}

fn protected_operand(space: &super::work_files::FileSpace<'_>, profile: &LoadedProfile, root: &crate::beneath::Dir,
                     mode: SandboxMode, op: &super::work_files::Operand) -> bool {
    use super::work_files;
    let (config, cwd, raw, replace) = (space.config, space.cwd, op.path.as_str(), op.replace);
    let expanded;
    let target = if mode == SandboxMode::Podman && (raw.starts_with("$TMPDIR/") || raw.starts_with("${TMPDIR}/")) {
        // Podman does not necessarily define TMPDIR. With no value the
        // following slash is the root of the container, not workspace/.tmp.
        let temp = profile.terminal.docker_env.get("TMPDIR").map(String::as_str).unwrap_or("");
        expanded = format!("{temp}/{}", raw.split_once('/').unwrap().1);
        &expanded
    } else { raw };
    let path = Path::new(target);
    if path.components().any(|c| c == std::path::Component::ParentDir) { return true; }
    if mode != SandboxMode::ExpertUnsandboxed {
        if space.own_outbox(path) {
            return !replace && space.outbox_delivery(path);
        }
        if replace && (touches_own_folder(profile, target)
            || (!op.unresolved && (space.creation(path) || space.own_shared_output(path)))) {
            return false;
        }
    }
    if path.is_absolute() && (overlaps_mount(profile, path) || shared_folder_mounts(profile).iter()
        .any(|(host, _)| path.starts_with(host))) { return true; }
    if ["/partage", "/fichiers", "/lecture"].iter().any(|dir| path.starts_with(dir)) { return true; }
    let rel = super::builtin_tools::workspace_relative(profile, target)
        .filter(|_| !target.starts_with("$TMPDIR/")).or_else(|| work_files::relative(cwd, target));
    if let Some(rel) = rel {
        if rel.as_os_str().is_empty() { return true; }
        if target.contains(['*', '?', '[']) { return true; }
        if replace { return !work_files::private_output(profile, root, &rel); }
        return !work_files::private(config, profile, root, &[rel]).unwrap_or(false);
    }
    // Only sandbox-internal paths are private by construction. Host /tmp is shared.
    mode == SandboxMode::ExpertUnsandboxed || path == Path::new("/") ||
        (!replace && work_files::handed_over(config, &profile.agent_name, cwd, path).map_or(true, |m| m.is_some()))
}

/// Only the exact private directory chosen by the bridge can be labelled for a
/// single container. A hand-installed profile, a share or an explicit volume is
/// not ours to relabel, even if its name happens to end with "workspace".
fn private_workspace(config: &Config, profile: &LoadedProfile) -> Result<Option<String>, String> {
    if has_workspace_mount(profile) {
        return Ok(None);
    }
    let cwd = &profile.terminal.cwd;
    let expected = if profile.coexist_hermes {
        super::profile::coexist_workspace(&profile.data_dir, &profile.agent_name)
    } else {
        let home = &profile.profile_dir;
        if crate::agent_restart::existing_hermes(config)
            || (home != &profile.hub_dir && home.parent() != Some(&profile.hub_dir.join("profiles")))
        {
            return Ok(None);
        }
        home.join("workspace")
    };
    if cwd != &expected || !cwd.is_absolute() || std::env::var_os("HOME").is_some_and(|h| Path::new(&h).starts_with(cwd)) {
        return Ok(None);
    }
    // A symlink in any component could turn the automatic -v …:Z into a
    // recursive relabel of HOME, ~/.hermes or someone else's files.
    if cwd.to_str().is_none_or(|s| s.contains(':')) {
        return Err("terminal: invalid workspace mount path".into());
    }
    let st = crate::beneath::Dir::open_exact(cwd).and_then(|d| d.stat_self())
        .map_err(|e| format!("terminal: invalid private workspace: {e}"))?;
    let overlaps = |path: &Path| {
        let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        cwd.starts_with(&real) || real.starts_with(cwd)
    };
    if st.uid != unsafe { libc::geteuid() }
        || shared_folder_mounts(profile).iter().any(|(path, _)| overlaps(path))
        || profile.read_only_paths.iter().any(|path| overlaps(path))
    {
        return Ok(None);
    }
    Ok(Some(format!("Z-{}-{}", st.dev, st.ino)))
}

// A bind mount can have the same device as its parent. Check mountinfo
// before walking any directories, matching the kernel's escaped path fields.
fn workspace_contains_mount(workspace: &Path, mounts: &[u8]) -> bool {
    let escaped = mount_field(workspace);
    mounts.split(|&b| b == b'\n').any(|line| {
        line.split(|&b| b == b' ').nth(4).and_then(|path| path.strip_prefix(escaped.as_bytes()))
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(b"/"))
    })
}

/// :Z changes inodes recursively. A file with an additional name outside this
/// tree would change there too. Count just multiply linked files, allowing
/// copies linked entirely inside the workspace. Never follow symbolic links.
pub(super) fn check_workspace_tree(workspace: &Path) -> std::io::Result<()> {
    use crate::beneath::{Dir, Kind, MAX_DEPTH};
    use std::{collections::HashMap, io};
    fn visit(dir: &Dir, dev: u64, depth: usize, links: &mut HashMap<(u64, u64), u64>) -> io::Result<()> {
        if depth > MAX_DEPTH {
            return Err(io::Error::other("workspace nested too deep"));
        }
        for (name, st) in dir.entries()? {
            if st.dev != dev {
                return Err(io::Error::other("mount in workspace"));
            }
            if st.kind == Kind::Dir {
                visit(&dir.sub_one(&name)?, dev, depth + 1, links)?;
            } else if st.nlink > 1 {
                let left = links.entry((st.dev, st.ino)).or_insert(st.nlink);
                *left = left.checked_sub(1).ok_or_else(|| io::Error::other("workspace changed"))?;
            }
        }
        Ok(())
    }
    let dir = Dir::open_exact(workspace)?;
    if cfg!(target_os = "linux") && workspace_contains_mount(&dir.real_path()?, &std::fs::read("/proc/self/mountinfo")?) {
        return Err(io::Error::other("mount in workspace"));
    }
    let mut links = HashMap::new();
    visit(&dir, dir.stat_self()?.dev, 0, &mut links)?;
    if links.values().any(|&left| left != 0) {
        return Err(io::Error::other("hard link outside workspace"));
    }
    Ok(())
}

// Keep existing containers where the bind options did not change. Cohabitation
// already used :Z on Linux. Only a managed, newly labelled mount needs a marker.
fn workspace_mount(
    config: &Config,
    profile: &LoadedProfile,
    selinux: bool,
) -> Result<(&'static str, Option<String>), String> {
    if !selinux {
        let options = if cfg!(target_os = "linux") && profile.coexist_hermes { "rw,Z" } else { "rw" };
        return Ok((options, None));
    }
    Ok(match private_workspace(config, profile)? {
        None => ("rw", None),
        Some(_) if profile.coexist_hermes => ("rw,Z", None),
        Some(identity) => ("rw,Z", Some(identity)),
    })
}

async fn ensure_persistent_podman_container(config: &Config, profile: &LoadedProfile, root: &crate::beneath::Dir,
                                            cname: &str) -> Result<String, String> {
    let _guard = lifecycle_lock(cname).await;
    let bin = &profile.terminal.docker_binary;
    let (skills, version) = refresh_skills(profile).await?;
    // Reject old writable binds, changed profiles and FUSE sessions from
    // an earlier bridge process. Never exec into those containers.
    static GENERATION: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| crate::py::token_urlsafe(16));
    let holder = crate::shares::holder_arg(config, &profile.agent_name);
    let args = &profile.terminal.docker_extra_args;
    if args.iter().any(|a| a != &holder && (a.starts_with("--mount") || a.starts_with("--volume")
        || a.starts_with("-v") || a.starts_with("--privileged"))) {
        return Err("terminal: use docker_volumes for guarded mounts".into());
    }
    use sha2::{Digest, Sha256};
    let epoch = if profile.terminal.docker_volumes.is_empty() { "" } else { GENERATION.as_str() };
    let version = hex::encode(Sha256::digest(serde_json::to_vec(&("guard-v1", epoch, version,
        &profile.terminal.docker_volumes, args)).map_err(|e| e.to_string())?));
    // The SELinux control file exists in both enforcing and permissive modes.
    let selinux = cfg!(target_os = "linux") && Path::new("/sys/fs/selinux/enforce").is_file();
    // A folder of the person's own is never relabelled. Its identity makes the container again when it changes.
    let elsewhere = super::work_folder::elsewhere(profile, root).map_err(|e| format!("terminal: {e}"))?;
    let (workspace_access, workspace) = match &elsewhere {
        Some((_, identity)) => ("rw", Some(identity.clone())),
        None => workspace_mount(config, profile, selinux)?,
    };
    let check = match &workspace {
        Some(id) => format!(r#" (eq (index .Config.Labels "bipagents.workspace") "{id}")"#),
        None => r#" (not (index .Config.Labels "bipagents.workspace"))"#.to_owned(),
    };
    // The egress proxy knows a sandbox's address by its agent, read from this label (sandbox_sites.rs
    // INSPECT_FORMAT, as Hermes labelled its own). Without it every site was refused as « unknown-sandbox » (Alex
    // 19/12, Oura from Wellness). A running container made without it is stale: made again with it.
    let agent_label = profile_label(&profile.agent_name);
    let check = format!(r#"{check} (eq (index .Config.Labels "hermes-profile") "{agent_label}")"#);
    let home = if cfg!(target_os = "linux") {
        super::sandbox_home::prepare(config, profile).map_err(|e| format!("terminal: invalid sandbox home: {e}"))?
    } else {
        None
    };
    // Never delete an older Rust container to add a mount. Its writable layer
    // might hold the only copy of a file under /root. Preserve it for recovery.
    // One made with a home mounted holds nothing of it: another home (the disk's number changed with a restart, or
    // the place moved to another disk) only makes it stale.
    let (same_home, check) = match &home {
        Some(h) => (
            r#"(and .Config.Labels (index .Config.Labels "bipagents.home"))"#.to_owned(),
            format!(r#"{check} (eq (index .Config.Labels "bipagents.home") "{}")"#, h.identity),
        ),
        None => (r#"(not (and .Config.Labels (index .Config.Labels "bipagents.home")))"#.to_owned(), check),
    };
    // A legacy Docker container can have no label map at all.
    let format = concat!(
        r#"{{if not HOME}}home-conflict{{else if and .Config.Labels (eq (index .Config.Labels "bipagents.skills") "VERSION")CHECK}}"#,
        "{{.State.Status}}{{else}}stale{{end}} {{.ID}}"
    ).replace("HOME", &same_home).replace("VERSION", &version).replace("CHECK", &check);
    let format = if is_docker(bin) { format.replace(".ID", ".Id") } else { format };
    let inspect = tokio::time::timeout(
        Duration::from_secs(5),
        Command::new(bin)
            .kill_on_drop(true)
            .args(["container", "inspect", "-f", &format, cname])
            .output(),
    )
    .await
    .map_err(|_| "terminal: sandbox inspection timed out".to_string())?
    .map_err(|e| format!("terminal: sandbox inspection failed: {e}"))?;
    if inspect.status.success() {
        let text = String::from_utf8_lossy(&inspect.stdout);
        let (state, id) = text.trim().split_once(' ').ok_or("terminal: invalid sandbox status")?;
        if state == "home-conflict" {
            return Err("terminal: previous sandbox preserved. Recover its /root before replacing the container.".into());
        }
        if state == "running" {
            return Ok(id.to_owned());
        }
        // A paused or stopping instance cannot accept exec, even on runtimes
        // which still report State.Running=true while it is being stopped.
        remove_locked(bin, id).await?;
    } else if String::from_utf8_lossy(&inspect.stderr).contains("not known") {
        // half removed (`remove_locked`), only its name is left: « container not known » (Podman 5), « layer not known » (4.9)
        remove_locked(bin, cname).await?;
    }

    let profile_arg = format!("hermes-profile={agent_label}");
    let mut start = Command::new(bin);
    start.kill_on_drop(true);
    start.args([
        "run",
        "-d",
        "--rm",
        "--init",
        "--name",
        cname,
        "--label",
        "hermes-agent=1",
        "--label",
        profile_arg.as_str(),
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges",
        "--pids-limit=256",
        "--tmpfs",
        "/tmp:rw,noexec,nosuid,size=256m",
    ]);
    // Blocker #5: memory limit (default 512m) unless already specified in `docker_extra_args`.
    let extra_sets_memory = profile
        .terminal
        .docker_extra_args
        .iter()
        .any(|a| a == "--memory" || a.starts_with("--memory=") || a == "-m");
    if !extra_sets_memory {
        let mem = profile.terminal.docker_memory.as_deref().unwrap_or("512m");
        start.args(["--memory", mem]);
    }
    // Blocker #5: enforce `--network none` whenever `docker_network: false` OR on hosted/sandboxed places with no
    // explicit network — UNLESS `docker_extra_args` already configures the bridge's `--network=bipagents-sandbox`
    // (avoids Podman's `cannot set multiple networks without bridge network mode` error on real BipAgents places!).
    let extra_sets_network = profile
        .terminal
        .docker_extra_args
        .iter()
        .any(|a| a == "--network" || a.starts_with("--network=") || a == "--net" || a.starts_with("--net="));
    if !extra_sets_network {
        if let Some(net) = &profile.terminal.docker_network {
            start.args(["--network", net]);
        } else if config.cloud || crate::handover::on_offer() || profile.sandboxed {
            start.args(["--network", "none"]);
        }
    }
    // Blocker #5: always mount the agent's workspace at `/workspace` (unless already mounted by `docker_volumes`)
    // and set `-w /workspace` so terminal, file tools, and `execute_code` share the exact same workspace!
    // Only at container creation, never on a regular exec.
    let separate_workspace = !has_workspace_mount(profile) || profile.outbox_alias();
    if separate_workspace && !profile.terminal.docker_volumes.is_empty() {
        let cwd = profile.terminal.cwd.canonicalize().map_err(|e| e.to_string())?;
        if shared_folder_mounts(profile).iter().any(|(path, _)| {
            let at = path.canonicalize().unwrap_or_else(|_| path.clone());
            at.starts_with(&cwd) || cwd.starts_with(at)
        }) {
            return Err("terminal: keep personal folders separate from the writable workspace".into());
        }
    }
    if (selinux && workspace_access == "rw,Z") || (separate_workspace && !profile.terminal.docker_volumes.is_empty()) {
        let cwd = profile.terminal.cwd.clone();
        tokio::task::spawn_blocking(move || check_workspace_tree(&cwd)).await
            .map_err(|e| e.to_string())?.map_err(|e| format!("terminal: unsafe workspace: {e}"))?;
    }
    if let Some(identity) = workspace {
        start.args(["--label", &format!("bipagents.workspace={identity}")]);
    }
    if !has_workspace_mount(profile) {
        let source = elsewhere.as_ref().map_or(&profile.terminal.cwd, |(at, _)| at);
        start.args(["-v", &format!("{}:/workspace:{workspace_access}", source.display())]);
        // Fedora: labelling the person's folder would change all its files, for good, and those they are hard linked
        // to. This container goes without SELinux's own confinement instead, as on Debian; the rest is the same.
        if selinux && elsewhere.is_some() {
            start.arg("--security-opt=label=disable");
        }
    }
    if profile.outbox_alias() {
        start.args(["-v", &format!("{}:/envoi:{workspace_access}", profile.terminal.cwd.display())]);
    }
    if let Some(home) = home {
        let identity = format!("bipagents.home={}", home.identity);
        let volume = tokio::task::spawn_blocking(move || home.mount(selinux)).await
            .map_err(|e| e.to_string())?.map_err(|e| format!("terminal: unsafe sandbox home: {e}"))?;
        start.args(["--label", &identity, "-v", &volume]);
    }
    start.args(["-w", "/workspace"]);
    let target = super::skill_files::MOUNT;
    let access = if cfg!(target_os = "linux") { "ro,Z" } else { "ro" };
    start.args(["--label", &format!("bipagents.skills={version}"), "-v", &format!("{}:{target}:{access}", skills.display())]);
    #[cfg(target_os = "linux")]
    let mut views = Vec::new();
    for spec in &profile.terminal.docker_volumes {
        let volume = super::file_change::Volume::parse(spec)?;
        if volume.target.starts_with(target) { continue; }
        if volume.readonly {
            if !spec.split(':').nth(2).is_some_and(|o| o.split(',').any(|s| s == "ro")) {
                return Err("terminal: read-only volume requires ro".into());
            }
            start.args(["-v", spec]);
            continue;
        }
        // Docker's daemon cannot bind a rootless Podman FUSE view. Keep its
        // direct mounts and the pre-execution approval policy together. The agent's own folder needs no view.
        if is_docker(bin) || volume.own() {
            if volume.own() && volume.source.starts_with('/') && Path::new(volume.source).is_dir() {
                super::work_folder::follow(profile, Path::new(volume.source)).map_err(|e| format!("terminal: {e}"))?;
            }
            start.args(["-v", spec]);
            continue;
        }
        #[cfg(target_os = "linux")]
        {
            let spec = spec.clone();
            let binary = bin.clone();
            let agent = profile.agent_name.clone();
            let outputs = crate::authored_files::Outputs::new(&profile.data_dir, &agent);
            let view = tokio::task::spawn_blocking(move || {
                let volume = super::file_change::Volume::parse(&spec)?;
                let folder = volume.folder(&agent, &outputs)?;
                super::guarded_mount::Mount::new(&folder, volume.target, &binary, outputs).map_err(|e| format!("terminal: guarded mount failed: {e}"))
            }).await.map_err(|e| e.to_string())??;
            start.args(["-v", &format!("{}:{}:rw", view.path.display(), volume.target.display())]);
            views.push(view);
        }
        #[cfg(not(target_os = "linux"))]
        return Err("terminal: use native Seatbelt for writable shares".into());
    }
    for (k, v) in &profile.terminal.docker_env {
        start.args(["-e", &format!("{k}={v}")]);
    }
    start.args(["-e", &format!("TZ={}", profile.timezone)]);
    for extra in &profile.terminal.docker_extra_args {
        start.arg(extra);
    }
    start.arg(&profile.terminal.docker_image);
    // --init forwards SIGTERM directly to sleep instead of a shell waiting on it.
    start.args(["sleep", "2147483647"]);

    let out = tokio::time::timeout(Duration::from_secs(30), start.output())
        .await
        .map_err(|_| "terminal: timed out starting sandbox container".to_string())?
        .map_err(|e| format!("terminal: failed to start sandbox container: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("terminal: failed to start sandbox container: {err}"));
    }
    let id = String::from_utf8_lossy(&out.stdout).split_whitespace().last().map(str::to_owned)
        .ok_or("terminal: missing sandbox container ID")?;
    // The engine opened the folder by its path: before any command, it must be the one checked. (A Mac's engine runs
    // in a virtual machine, with other identities.)
    if let Some((_, identity)) = elsewhere.filter(|_| cfg!(target_os = "linux") && !has_workspace_mount(profile)) {
        let mut stat = Command::new(bin);
        stat.kill_on_drop(true).args(["exec", &id, "stat", "-c", "%d-%i", "/workspace"]);
        let seen = tokio::time::timeout(Duration::from_secs(10), stat.output()).await;
        if !seen.is_ok_and(|out| out.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == identity)) {
            remove_locked(bin, &id).await?;
            return Err("terminal: the working folder changed while it was being opened, try again".into());
        }
    }
    Ok(id)
}

/// Reads at most `max_bytes` from an async pipe and drains/closes so runaway output NEVER OOMs `bipbridge` (#15).
async fn read_pipe_capped<R: tokio::io::AsyncRead + Unpin>(mut reader: R, max_bytes: usize) -> Vec<u8> {
    use tokio::io::AsyncReadExt;
    let mut buf = Vec::with_capacity(max_bytes.min(8192));
    let mut chunk = [0u8; 4096];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if buf.len() < max_bytes {
                    let take = (max_bytes - buf.len()).min(n);
                    buf.extend_from_slice(&chunk[..take]);
                }
            }
        }
    }
    buf
}

/// The host shell has no /workspace mount. Rewrite only unambiguous
/// literal removal operands, never text in a script, quotes or expansions.
fn local_aliases(command: &str) -> Option<String> {
    if !command.contains("/workspace/") || CHDIR.is_match(command)
        || command.contains(['\'', '"', '\\', '$', '`', '(', ')', '#', '<', '>', '|', '*', '?', '[', '{']) {
        return None;
    }
    let mut result = String::new();
    for piece in command.split_inclusive([';', '&', '\n']) {
        let body = piece.trim_end_matches([';', '&', '\n']);
        if body.contains("/workspace/") {
            let op = super::work_files::Removal::parse(body)?;
            for target in &op.targets {
                if target.contains("/workspace/") && (!target.starts_with("/workspace/")
                    || target.matches("/workspace/").count() != 1
                    || super::work_files::relative(Path::new("/workspace"), target).is_none()) { return None; }
            }
            result.push_str(&piece.replace("/workspace/", "./"));
        } else { result.push_str(piece); }
    }
    Some(result)
}

fn private_temp(root: &crate::beneath::Dir) -> Result<PathBuf, String> {
    root.make_dirs(Path::new(".tmp"), Some(0o700))
        .or_else(|_| root.make_dirs(Path::new(".tmp-private"), Some(0o700)))
        .and_then(|dir| dir.real_path()).map_err(|e| format!("terminal: temp directory invalid: {e}"))
}

/// Executes a terminal command with mandatory sandboxing (persistent per-agent Podman container on Linux/aibox
/// so `pip install` and workspace state survive across commands [Claude Re-measurement #7], Seatbelt on macOS,
/// or approval-gated local execution for eligible unlinked personal profiles).
pub async fn exec_sandboxed_terminal(
    config: &Config,
    profile: &LoadedProfile,
    args: &Map<String, Value>,
    approve_risky: Option<ApprovalCallback>,
) -> Result<String, String> {
    exec_local_or_sandboxed(config, profile, args, None, approve_risky).await
}

pub(super) async fn exec_local_or_sandboxed(
    config: &Config,
    profile: &LoadedProfile,
    args: &Map<String, Value>,
    code: Option<&str>,
    approve_risky: Option<ApprovalCallback>,
) -> Result<String, String> {
    let command = args.get("command").and_then(Value::as_str).ok_or("terminal: missing `command`")?;
    let timeout_secs = args.get("timeout").and_then(Value::as_u64).unwrap_or(60).clamp(1, 300);
    let started_at = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64();

    let zone = profile.current_zone(&crate::dates::load(config));
    let timezone = zone.name();
    let tz_quoted = shlex::try_quote(timezone).unwrap_or_else(|_| "UTC".into());
    let root = profile.workspace().map_err(|e| format!("terminal: workspace invalid: {e}"))?;
    let mode = resolve_sandbox_mode(config, profile).await?;
    let mut podman_id: Option<String> = None;
    let alias = (mode != SandboxMode::Podman && code.is_none()).then(|| local_aliases(command)).flatten();
    let shell = alias.as_deref().unwrap_or(command);
    let wrapped = format!("export TZ={tz_quoted}; {shell}");
    let source = code.unwrap_or(command);
    let removal = if code.is_none() { super::work_files::Removal::parse(command) } else { None };
    let local = mode == SandboxMode::ExpertUnsandboxed;
    if local {
        tracing::warn!(target: "bipbridge::sandbox", "Unsandboxed terminal: no write-time file protection. Use Podman on Linux or Seatbelt on macOS.");
    }
    if local && (profile.coexist_hermes || config.cloud || crate::handover::on_offer() || profile.isolated || profile.sandboxed) {
        return Err("terminal: unsandboxed mode is forbidden on hosted, isolated or coexisting places".into());
    }
    let cwd = &profile.terminal.cwd;
    let paths = removal.as_ref().and_then(|op| op.local(profile));
    // Only the native local backend lacks the /workspace mount. Never
    // approve a shell string as a side effect of recognizing a draft.
    let cleanup = removal.as_ref().zip(paths.as_ref()).filter(|_| local);
    let mut ask = needs_file_approval(config, profile, &root, mode, source, removal.as_ref())
        || (local && if cleanup.is_some() { risks_other_actions(source, cwd) } else { is_risky_command(code.unwrap_or(shell), cwd) });
    let guarded = !local && (mode != SandboxMode::Podman || !is_docker(&profile.terminal.docker_binary));
    if ask && guarded && !profile.terminal.docker_volumes.is_empty()
        && (mode != SandboxMode::Podman || !profile.terminal.docker_image.is_empty()) {
        // Do not approve a shell string that still cannot write a protected file.
        // Explicit file_change sends one revision-bound card instead.
        let space = super::work_files::FileSpace { config, agent: &profile.agent_name, cwd,
            volumes: &profile.terminal.docker_volumes };
        let targets = space.resolve(super::work_files::file_operands(cwd, source));
        let shares = shared_folder_mounts(profile);
        // « .. » may lead to the agent's own folder, written without a guard.
        let own = own_folders(profile).next().is_some();
        let mounted = |op: &super::work_files::Operand| !(own && op.path.contains("..")) && !touches_own_folder(profile, &op.path)
            && (overlaps_mount(profile, Path::new(&op.path)) || shares.iter().any(|(host,_)| Path::new(&op.path).starts_with(host)));
        if targets.iter().any(mounted) {
            ask = targets.iter().any(|op| !mounted(op) && protected_operand(&space, profile, &root, mode, op));
        }
    }
    if ask {
        let approved = match approve_risky {
            Some(cb) => {
                let desc = format!("Commande système{} :\n{}", if local { " hors bac à sable (mode expert)" } else { "" },
                                   source.chars().take(400).collect::<String>());
                cb(source.to_owned(), desc).await
            }
            None => false,
        };
        if !approved {
            return Err(COMMAND_DENIED.into());
        }
    }
    // An approval is specific to the original execution environment.
    if local && crate::home_link::requires_sandbox(Path::new(&config.data_dir())) {
        return Err("terminal: computer linked during approval, retry in the sandbox".into());
    }
    if let Some((op, paths)) = cleanup {
        op.execute(&root, paths).map_err(|e| format!("terminal: cleanup failed: {e}"))?;
        return Ok("exit_code: 0\n".into());
    }
    let mut cmd = match mode {
        SandboxMode::Podman => {
            if profile.terminal.docker_image.trim().is_empty() {
                return Err("terminal: sandbox container image is not configured; host shell execution is forbidden".into());
            }
            let cname = persistent_container_name(profile);
            let id = ensure_persistent_podman_container(config, profile, &root, &cname).await?;
            podman_id = Some(id.clone());
            let mut c = Command::new(&profile.terminal.docker_binary);
            c.kill_on_drop(true);
            c.arg("exec");
            if code.is_some() {
                c.arg("-i");
            }
            c.args([
                "-w",
                "/workspace",
                "-e",
                &format!("TZ={timezone}"),
                &id,
                "sh",
                "-c",
                &wrapped,
            ]);
            c
        }
        SandboxMode::MacSeatbelt => {
            let at = root.real_path().map_err(|e| format!("terminal: workspace invalid: {e}"))?;
            let agent_tmp = private_temp(&root)?;
            let shares = shared_folder_mounts(profile);
            let (skills, _) = refresh_skills(profile).await?;
            let mut sbpl = build_macos_seatbelt_profile(&profile.terminal.cwd, &at, &agent_tmp, &shares,
                &own_folders(profile).map(|v| v.source.into()).collect::<Vec<_>>(), false);
            sbpl.push_str(&format!("(allow file-read* (subpath \"{}\"))\n", sbpl_escape(&skills)));
            let mut c = Command::new("/usr/bin/sandbox-exec");
            c.kill_on_drop(true);
            c.args(["-p", &sbpl, "/bin/sh", "-c", &wrapped])
                .current_dir(&at)
                .env("TZ", timezone)
                .env("TMPDIR", &agent_tmp);
            c
        }
        SandboxMode::ExpertUnsandboxed => {
            let tmp = private_temp(&root)?;
            let mut c = Command::new("/bin/sh");
            c.kill_on_drop(true);
            c.process_group(0).arg("-c")
                .arg(&wrapped)
                .current_dir(&profile.terminal.cwd)
                .env("TMPDIR", tmp)
                .env("TZ", timezone);
            c
        }
    };

    cmd.stdin(if code.is_some() { std::process::Stdio::piped() } else { std::process::Stdio::null() })
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    #[cfg(target_os = "macos")]
    let creations = if mode == SandboxMode::MacSeatbelt {
        let shares = shared_folder_mounts(profile);
        tokio::task::spawn_blocking(move || crate::authored_files::Creations::snapshot(shares)).await.ok()
    } else {
        None
    };
    let mut child = cmd.spawn().map_err(|e| format!("failed to run command: {e}"))?;
    // Followed on its own until its last process ends: a command left behind with « & » stops at the link too.
    let mut stopped = tokio::spawn(stop_when_linked(profile.data_dir.clone(), child.id().filter(|_| local)));
    let stdin_pipe = child.stdin.take();
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    // Medium #15: read stdout & stderr incrementally capped at 64 KiB each so runaway output never OOMs `bipbridge`!
    const MAX_STREAM_BYTES: usize = 64 * 1024;
    let run_fut = async {
        let out_fut = async {
            match stdout_pipe {
                Some(p) => read_pipe_capped(p, MAX_STREAM_BYTES).await,
                None => Vec::new(),
            }
        };
        let err_fut = async {
            match stderr_pipe {
                Some(p) => read_pipe_capped(p, MAX_STREAM_BYTES).await,
                None => Vec::new(),
            }
        };
        let write_code = async move {
            use tokio::io::AsyncWriteExt;
            if let (Some(mut input), Some(source)) = (stdin_pipe, code) {
                input.write_all(source.as_bytes()).await?;
            }
            Ok::<(), std::io::Error>(())
        };
        let (out_bytes, err_bytes, status, written) = tokio::join!(out_fut, err_fut, child.wait(), write_code);
        written?;
        status.map(|st| (st, out_bytes, err_bytes))
    };

    let result = tokio::select! {
        result = tokio::time::timeout(Duration::from_secs(timeout_secs), run_fut) => result,
        Ok(true) = &mut stopped => return Err("terminal: computer linked, host command stopped".into()),
    };
    let (status, out_bytes, err_bytes) = match result {
        Ok(res) => res.map_err(|e| format!("failed to wait on command: {e}"))?,
        Err(_) => {
            let _ = child.start_kill();
            // Ensure timed-out Podman container is forcibly removed immediately (Claude Finding #2).
            if let Some(id) = podman_id {
                let _ = remove_container(profile, Some(&id)).await;
            }
            return Err(format!("command timed out after {timeout_secs}s"));
        }
    };

    #[cfg(target_os = "macos")]
    if let Some(creations) = creations {
        let end = SystemTime::now();
        let outputs = crate::authored_files::Outputs::new(&profile.data_dir, &profile.agent_name);
        let _ = tokio::task::spawn_blocking(move || creations.finish(end, outputs)).await;
    }
    let code = status.code().unwrap_or(-1);
    let mut combined = String::new();
    let stdout = String::from_utf8_lossy(&out_bytes);
    let stderr = String::from_utf8_lossy(&err_bytes);
    if !stdout.is_empty() {
        combined.push_str(&stdout);
    }
    if !stderr.is_empty() {
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(&stderr);
    }
    let mut clipped: String = combined.chars().take(16_000).collect();

    if guarded && profile.terminal.docker_volumes.iter().any(|s| super::file_change::Volume::parse(s).is_ok_and(|v| !v.readonly))
        && ["Operation not permitted", "Permission denied", "EPERM", "EACCES", "Read-only file system"]
            .iter().any(|s| combined.contains(s)) {
        clipped.push_str("\nIf a protected write failed: ");
        clipped.push_str(super::file_change::GUIDE);
    }

    // Patch 0031: detect OOM kills via exit 137 or `/run/bipagents/stopped/<uid>.json`.
    if code == 137 || seat_stopped_since(started_at) {
        // Recycle container after an OOM kill so the next command starts cleanly.
        if let Some(id) = podman_id {
            let _ = remove_container(profile, Some(&id)).await;
        }
        clipped.push_str(MEMORY_STOPPED_NOTE);
    }
    Ok(format!("exit_code: {code}\n{clipped}"))
}

/// Kills the group of a command run on the computer itself once that computer is linked (true). False: the group ended.
async fn stop_when_linked(data_dir: PathBuf, group: Option<u32>) -> bool {
    let Some(group) = group.map(|pid| pid as libc::pid_t) else { return false };
    loop {
        // SAFETY: process_group(0) gave this command its own group. Its number isn't given again while a process is in it.
        if unsafe { libc::killpg(group, 0) } != 0 {
            return false;
        }
        if tokio::time::timeout(Duration::from_millis(250), crate::home_link::wait_for_link(&data_dir)).await.is_ok() {
            // SAFETY: as above.
            unsafe { libc::killpg(group, libc::SIGKILL) };
            return true;
        }
    }
}

fn seat_stopped_since(started_at: f64) -> bool {
    let uid = unsafe { libc::geteuid() };
    let path = format!("/run/bipagents/stopped/{uid}.json");
    let Ok(raw) = std::fs::read_to_string(path) else { return false };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else { return false };
    v.get("at").and_then(Value::as_f64).is_some_and(|at| at >= started_at - 1.0)
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn only_private_workspaces_get_the_container_label() {
    use super::profile::load_profile;
    use crate::config::AgentConfig;
    use std::{fs, os::unix::fs::symlink};

    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let mut cfg = Config::with_key("test");
    cfg.hermes.home = home.join(".hermes").to_string_lossy().into_owned();
    cfg.outbox.db_path = home.join("bridge/data.db").to_string_lossy().into_owned();
    let agent = AgentConfig { name: "bip".into(), ..Default::default() };
    let p = load_profile(&cfg, &agent);
    let cwd = &p.terminal.cwd;
    fs::create_dir_all(cwd).unwrap();
    assert!(private_workspace(&cfg, &p).unwrap().is_some());
    assert_eq!(workspace_mount(&cfg, &p, false).unwrap(), ("rw", None));
    let (access, marker) = workspace_mount(&cfg, &p, true).unwrap();
    assert_eq!(access, "rw,Z");
    assert!(marker.is_some());
    let hub = load_profile(&cfg, &AgentConfig { name: "default".into(), ..Default::default() });
    fs::create_dir_all(&hub.terminal.cwd).unwrap();
    assert!(private_workspace(&cfg, &hub).unwrap().is_some());

    let alias = home.join("alias");
    symlink(cwd, &alias).unwrap();
    for spec in [
        "/other:/workspace/:rw".into(),
        format!("{}:/partage:ro", alias.display()),
        format!("{}:/envoi:rw", cwd.display()),
        format!("{}:/lecture:ro", p.profile_dir.display()),
        format!("{}/shared:/partage:ro", cwd.display()),
    ] {
        let mut other = p.clone();
        other.terminal.docker_volumes.push(spec);
        assert!(private_workspace(&cfg, &other).unwrap().is_none());
    }
    for path in [home, &p.hub_dir, &p.profile_dir, &home.join("private/workspace")] {
        let mut other = p.clone();
        other.terminal.cwd = path.to_owned();
        assert!(private_workspace(&cfg, &other).unwrap().is_none());
    }
    let mut external = p.clone();
    external.profile_dir = home.join("other");
    external.terminal.cwd = external.profile_dir.join("workspace");
    assert!(private_workspace(&cfg, &external).unwrap().is_none());

    fs::remove_dir(cwd).unwrap();
    symlink(home, cwd).unwrap();
    assert!(private_workspace(&cfg, &p).is_err());
    fs::remove_file(cwd).unwrap();
    fs::remove_dir(&p.profile_dir).unwrap();
    fs::create_dir(home.join("workspace")).unwrap();
    symlink(home, &p.profile_dir).unwrap();
    assert!(private_workspace(&cfg, &p).is_err());

    cfg.source_path = Some(home.join("bridge.toml").to_string_lossy().into_owned());
    fs::write(home.join("existing-hermes.json"), r#"{"preexisting":true}"#).unwrap();
    assert!(private_workspace(&cfg, &hub).unwrap().is_none());
    cfg.hermes.coexist_hermes = true;
    let mut adopted = load_profile(&cfg, &agent);
    adopted.workspace().unwrap();
    assert!(private_workspace(&cfg, &adopted).unwrap().is_some());
    assert!(adopted.outbox_alias());
    assert_eq!(workspace_mount(&cfg, &adopted, false).unwrap(), ("rw,Z", None));
    assert_eq!(workspace_mount(&cfg, &adopted, true).unwrap(), ("rw,Z", None));
    adopted.terminal.docker_volumes.push("/shared:/envoi/:ro".into());
    assert!(!adopted.outbox_alias());
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn selinux_does_not_cross_mounts_or_label_external_hard_links() {
    use std::{fs, os::unix::fs::symlink};
    let root = Path::new("/tmp/a b");
    assert!(workspace_contains_mount(root, br"1 0 0:1 / /tmp/a\040b/foo rw"));
    assert!(workspace_contains_mount(root, br"1 0 0:1 / /tmp/a\040b rw"));
    assert!(!workspace_contains_mount(root, br"1 0 0:1 / /tmp/a\040before rw"));
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("workspace");
    fs::create_dir_all(dir.join("nested")).unwrap();
    fs::write(dir.join("first"), "ok").unwrap();
    fs::hard_link(dir.join("first"), dir.join("nested/second")).unwrap();
    symlink(tmp.path(), dir.join("nested/ignored")).unwrap();
    check_workspace_tree(&dir).unwrap();
    fs::hard_link(dir.join("first"), tmp.path().join("outside")).unwrap();
    assert!(check_workspace_tree(&dir).is_err());
}

/// The egress proxy finds a sandbox's agent from its `hermes-profile` label (sandbox_sites.rs INSPECT_FORMAT): a
/// container is made with it, and a running one without it is made again (Alex 19/12: Oura refused as « unknown-sandbox »).
#[cfg(all(test, target_os = "linux"))]
#[tokio::test]
async fn a_sandbox_carries_its_agent_for_the_egress_proxy() {
    use super::profile::load_profile;
    use crate::config::AgentConfig;
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let mut cfg = Config::with_key("test");
    cfg.hermes.home = home.join(".hermes").to_string_lossy().into_owned();
    cfg.outbox.db_path = home.join("bridge/data.db").to_string_lossy().into_owned();
    let mut p = load_profile(&cfg, &AgentConfig { name: "wellness".into(), ..Default::default() });
    std::fs::create_dir_all(&p.terminal.cwd).unwrap();
    let log = home.join("engine.log");
    let engine = home.join("podman");
    // `container inspect` answers with the format it was given (to read the reuse check), then says « gone ».
    std::fs::write(&engine, format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> {log}\ncase \"$1 $2\" in\n  'container inspect') exit 1 ;;\n  run*) echo fakeid ;;\nesac\nexit 0\n",
        log = log.display()
    )).unwrap();
    std::fs::set_permissions(&engine, std::fs::Permissions::from_mode(0o700)).unwrap();
    p.terminal.docker_binary = engine.to_string_lossy().into_owned();
    let _ = ensure_persistent_podman_container(&cfg, &p, &p.workspace().unwrap(), "hermes-test").await;
    let calls = std::fs::read_to_string(&log).unwrap();
    let inspect = calls.lines().find(|l| l.starts_with("container inspect")).expect("an inspection first");
    assert!(inspect.contains(r#"(eq (index .Config.Labels "hermes-profile") "wellness")"#), "{inspect}");
    let run = calls.lines().find(|l| l.starts_with("run ")).expect("a container made");
    assert!(run.contains("--label hermes-profile=wellness"), "{run}");
    assert!(run.contains("--label hermes-agent=1"), "{run}");
    assert_eq!(profile_label("we\"ll ness}}"), "wellness");
}

#[test]
fn guarded_seatbelt_profile() {
    let path = PathBuf::from("/test/share");
    let profile = build_macos_seatbelt_profile(
        Path::new("/test/work"),
        Path::new("/test/work"),
        Path::new("/test/tmp"),
        &[(path, false), ("/test/read".into(), true)],
        &[],
        false,
    );
    assert!(profile.contains("(deny file-write* (subpath \"/test/share\")"));
    assert!(profile.contains("(allow file-write-create (subpath \"/test/share\")"));
    assert!(!profile.contains("(allow file-write-create (subpath \"/test/read\")"));
}

#[cfg(target_os = "macos")]
#[test]
fn guarded_seatbelt_live() {
    let base = std::env::temp_dir().canonicalize().unwrap().join(format!("bip-seat-{}", std::process::id()));
    std::fs::create_dir(&base).unwrap();
    let work = base.join("work");
    let share = base.join("share");
    std::fs::create_dir(&work).unwrap();
    std::fs::create_dir(&share).unwrap();
    std::fs::create_dir(share.join("empty")).unwrap();
    std::fs::write(share.join("old"), "original").unwrap();
    let profile = build_macos_seatbelt_profile(&work, &work, &work, &[(share.clone(), false)], &[], false);
    let status = std::process::Command::new("/usr/bin/sandbox-exec")
        .current_dir(&work)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("SHARE", &share)
        .args([
            "-p",
            &profile,
            "/bin/sh",
            "-ec",
            r#"
          p="$SHARE/o"; p="${p}ld"
          echo ok > "$SHARE/new"
          cat "$p"
          echo draft > draft
          echo updated > draft
          mv draft draft2
          rm draft2
          echo other > other
          if echo fail > "$p"; then exit 10; fi
          if rm "$p"; then exit 11; fi
          if mv -f other "$p"; then exit 12; fi
          if rmdir "$SHARE/empty"; then exit 13; fi
        "#,
        ])
        .status()
        .unwrap();
    let old = std::fs::read(share.join("old"));
    let new = std::fs::read(share.join("new"));
    std::fs::remove_dir_all(base).unwrap();
    assert!(status.success(), "{status}");
    assert_eq!(old.unwrap(), b"original");
    assert_eq!(new.unwrap(), b"ok\n");
}
