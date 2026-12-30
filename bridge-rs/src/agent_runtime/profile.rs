//! Profile, model, environment, memory, and skills loader for the native Rust agent runtime.
//!
//! Reads the exact on-disk layout written by `bridge-rs` (`profile_files.rs`, `model_choice.rs`,
//! `memory_edit.rs`, `own_skills.rs`): `config.yaml`, `.env`, `SOUL.md`, `memories/{MEMORY.md, USER.md}`,
//! and `skills/*/SKILL.md`. Re-reads `timezone` dynamically on every turn (patch 0008).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::agents_admin::pyyaml;
use crate::config::{AgentConfig, Config};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelWait {
    Offer,
    Cloud,
    Local,
}

impl ModelWait {
    pub(super) fn for_endpoint(hosted: bool, _provider: &str, url: &str) -> Self {
        // Both the offer and a home account can use EUrouter as "custom".
        if hosted && crate::outside_model::european_address(url) {
            Self::Offer
        } else if crate::outside_model::own_address(url) || !crate::outside_model::known_cloud_address(url) {
            // Any server that is not a known cloud service gets the long wait, whatever the provider's name:
            // LM Studio, Ollama or an OpenAI-compatible server on a LAN name (studio.lan, nas.fritz.box) reads the
            // prompt at home speed (review 20/12, small round).
            Self::Local
        } else {
            Self::Cloud
        }
    }
}

#[derive(Debug, Clone)]
pub struct ModelEndpoint {
    pub wait: ModelWait,
    pub provider: String,
    pub model: String,
    pub base_url: String,
    pub api_key: String,
    pub supports_vision: bool,
    /// The settings say it does not see (`supports_vision: false`; nothing written: nobody knows, photos go).
    pub blind: bool,
    pub default_reasoning_effort: Option<String>,
    pub provider_order: Vec<String>,
    /// Extra top-level request body fields from `providers.<name>.extra_body` (e.g. EUrouter `provider` routing + privacy!).
    pub extra_body: serde_json::Map<String, Value>,
    pub max_turns: usize,
}

#[derive(Debug, Clone, Default)]
pub struct McpServerSpec {
    pub name: String,
    pub url: Option<String>,
    pub headers: BTreeMap<String, String>,
    /// `auth: oauth` (« Se connecter avec… »): where its access token is, renewed there by connections.rs.
    pub token_file: Option<PathBuf>,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub timeout_secs: u64,
    pub call_context: bool,
    pub untrusted: bool,
}

#[derive(Debug, Clone)]
pub struct SkillMeta {
    pub name: String,
    pub description: String,
    pub category: String,
    pub optional: bool,
    pub path: PathBuf,
}

type SkillCache = HashMap<PathBuf, (crate::beneath::Stat, Option<SkillMeta>)>;

#[derive(Debug, Clone)]
pub struct TerminalSpec {
    pub backend: String,
    pub docker_binary: String,
    /// One asynchronous sandbox check per turn, shared by concurrent tools.
    pub(super) sandbox_available: std::sync::Arc<tokio::sync::OnceCell<bool>>,
    pub docker_image: String,
    pub docker_volumes: Vec<String>,
    pub docker_extra_args: Vec<String>,
    pub docker_env: BTreeMap<String, String>,
    pub docker_network: Option<String>,
    pub docker_memory: Option<String>,
    pub cwd: PathBuf,
}

#[derive(Debug, Clone)]
pub struct LoadedProfile {
    pub agent_name: String,
    pub profile_dir: PathBuf,
    pub hub_dir: PathBuf,
    pub(super) other_profiles: Vec<PathBuf>,
    /// Bridge data directory (`config.data_dir`), used for BipAgents-side metadata (e.g. cohabitation authored memory index)
    /// without cluttering the user's `~/.hermes` directory.
    pub data_dir: PathBuf,
    /// Hermes profile owner name matching upstream `store_owner_name(profile_dir) or 'default'`.
    pub hermes_profile_name: String,
    pub env: HashMap<String, String>,
    pub model: ModelEndpoint,
    pub navigation_model: Option<String>,
    pub vision_model: Option<ModelEndpoint>,
    pub image_endpoint: Option<ModelEndpoint>,
    pub timezone: String,
    pub(super) language: String,
    pub soul: String,
    pub user_profile_enabled: bool,
    pub memory_char_limit: usize,
    pub user_char_limit: usize,
    pub instructions_as_note: bool,
    pub clarify_timeout_secs: u64,
    pub browser_vault_only: bool,
    /// A conversation's turn, whose browser works in tasks: `browser_vault` only lists what is kept.
    pub(super) vault_list_only: bool,
    pub browser_cdp_url: Option<String>,
    pub order_first: Vec<String>,
    pub defer_rules: Vec<String>,
    pub compact_skill_categories: HashSet<String>,
    pub disabled_skills: HashSet<String>,
    // Recheck descriptors on each use, but parse a guide's YAML only once
    // per turn unless its inode, size, permissions or timestamps change.
    skill_cache: std::sync::Arc<std::sync::Mutex<SkillCache>>,
    /// Explicit `platform_toolsets.api_server` allowlist when present and non-composite (`Some(empty)` = fail-closed: no toolsets).
    pub explicit_toolsets: Option<HashSet<String>>,
    pub enabled_toolsets: HashSet<String>,
    pub disabled_toolsets: HashSet<String>,
    /// Toolsets explicitly turned ON via bridge-side overrides (`<data_dir>/rust-toolsets/<agent>.json`, Point 6).
    pub override_enabled_toolsets: HashSet<String>,
    pub mcp_servers: Vec<McpServerSpec>,
    pub terminal: TerminalSpec,
    /// Read-only directories accessible for reading (e.g. `upload_dir_host`), NEVER writable by file tools!
    pub read_only_paths: Vec<PathBuf>,
    pub sandboxed: bool,
    pub isolated: bool,
    pub is_family_or_project: bool,
    /// 1.3 cohabitation mode (`[hermes] coexist_hermes = true`): external MCP/plugins stay strictly Hermes-side,
    /// shared memory/skills/Hermes history count as untrusted (« lu dehors »), and `config.yaml` is never modified.
    pub coexist_hermes: bool,
    /// Compaction threshold in UTF-8 bytes (honors `compression.threshold_tokens` in `config.yaml`, default 153_000).
    pub compression_threshold_bytes: usize,
    /// Recent turns whose dialogue is preserved on compaction (honors `compression.protect_last_n`, default 4).
    pub compression_protect_last_n: usize,
}

/// A distinct, bridge-owned folder for each adopted agent. Encoding also keeps
/// case-sensitive agent IDs distinct on a case-insensitive filesystem.
pub(crate) fn coexist_workspace(data: &Path, agent: &str) -> PathBuf {
    data.join("workspaces").join(hex::encode(agent))
}

// Follow the person's selected zone, never device or cron.timezone. Adopted
// Hermes profiles may live outside profiles/<agent> and inherit hub defaults.
fn yaml_zone(cfg: &Value) -> Option<chrono_tz::Tz> {
    str_at(cfg, &["timezone"]).and_then(crate::dates::parse_zone)
}

fn local_zone(person: &crate::dates::Person, fallback: impl Iterator<Item = Option<chrono_tz::Tz>>) -> chrono_tz::Tz {
    crate::dates::parse_zone(&person.time_zone)
        .or_else(|| fallback.flatten().next())
        .unwrap_or_else(|| person.zone())
}

pub(crate) fn zone_at(person: &crate::dates::Person, profile: &Path, hub: &Path) -> chrono_tz::Tz {
    local_zone(person, [profile, hub].into_iter().map(|dir| yaml_zone(&load_yaml_json(&dir.join("config.yaml")))))
}

impl LoadedProfile {
    pub(super) fn current_zone(&self, person: &crate::dates::Person) -> chrono_tz::Tz {
        zone_at(person, &self.profile_dir, &self.hub_dir)
    }

    /// Unprobed profiles must not advertise or grant host execution.
    pub(crate) fn coexist_without_sandbox(&self) -> bool {
        self.coexist_hermes && self.terminal.sandbox_available.get() != Some(&true)
    }

    pub(crate) fn workspace(&self) -> std::io::Result<crate::beneath::Dir> {
        if self.coexist_hermes {
            // Refuse a symlink even in the workspace root itself.
            let data = crate::beneath::Dir::open_or_make(&self.data_dir)?;
            let relative = self.terminal.cwd.strip_prefix(&self.data_dir).map_err(std::io::Error::other)?;
            return data.make_dirs(relative, Some(0o700));
        }
        if crate::home_link::requires_sandbox(&self.data_dir) {
            return super::work_folder::open(self);
        }
        crate::beneath::Dir::open_or_make(&self.terminal.cwd)
    }

    /// Whether its working folder still opens once this computer is linked (work_folder.rs refuses some).
    pub(crate) fn workspace_once_linked(&self) -> bool {
        self.coexist_hermes || super::work_folder::open(self).is_ok()
    }

    pub(crate) fn outbox_alias(&self) -> bool {
        self.coexist_hermes && !self.terminal.docker_volumes.iter().any(|v| mounts_at(v, "/envoi"))
    }
}

// Container engines normalize repeated and trailing slashes in volume destinations.
pub(super) fn mounts_at(spec: &str, target: &str) -> bool {
    spec.split(':').nth(1).is_some_and(|dst| Path::new(dst) == Path::new(target))
}

/// Resolves the agent's profile directory on disk (identical to `agents_admin::profile_folder`: honors
/// hand-installed `agent.host_home` first, then `agent.hermes_home`, then `<hub>/profiles/<name>`).
pub fn resolve_profile_dir(config: &Config, agent: &AgentConfig) -> (PathBuf, PathBuf) {
    let hub_home = agent
        .space
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| (!config.hermes.home.is_empty()).then(|| PathBuf::from(&config.hermes.home)))
        .unwrap_or_else(|| PathBuf::from(crate::py::join(&crate::py::expanduser("~"), ".hermes")));

    if let Some(hh) = agent.host_home.as_deref().filter(|s| !s.is_empty()) {
        return (PathBuf::from(hh), hub_home);
    }
    if let Some(h) = agent.hermes_home.as_deref().filter(|s| !s.is_empty()) {
        let p = PathBuf::from(h);
        if p.join("config.yaml").is_file() || p.join("state.db").is_file() || p.is_dir() {
            return (p, hub_home);
        }
    }
    // B3: Hermes's primary/root profile ("default", or any agent whose `hermes_url` points directly
    // at `hub_url` without `/p/<name>`) lives directly in `~/.hermes` (`hub_home`), NOT `~/.hermes/profiles/default`!
    let is_root_profile = agent.name == "default"
        || (!config.hermes.hub_url.is_empty()
            && agent.hermes_url.trim_end_matches('/') == config.hermes.hub_url.trim_end_matches('/'));
    if is_root_profile {
        return (hub_home.clone(), hub_home);
    }
    let profile = hub_home.join("profiles").join(&agent.name);
    (profile, hub_home)
}

/// Builds BipAgents' own internal MCP server specs (`bipagents`, `bipagents_files`, `bipagents_pay`, `bipagents_vault`,
/// `bipagents_connectors`, `bipagents_checkout`, `bipagents_link`, plus `stealth` browser when configured) directly
/// from the bridge's own config/runtime — NEVER read from the user's `~/.hermes/config.yaml`!
/// C-n1: Every optional server (`pay`, `vault`, `connectors`, `checkout`, `link`) is filtered by its `offered()`
/// so the model never sees tools it is not permitted to use.
pub fn builtin_bridge_mcp_servers(config: &Config, agent: &AgentConfig) -> Vec<McpServerSpec> {
    let token = crate::agent_tools::runtime_token_for(&agent.name);
    let mut auth = BTreeMap::new();
    auth.insert("Authorization".to_string(), format!("Bearer {token}"));

    let mut servers = vec![McpServerSpec {
        name: crate::agent_tools::SERVER_NAME.to_string(),
        url: Some(crate::agent_tools::tools_url(config)),
        headers: auth.clone(),
        timeout_secs: 1800,
        call_context: true,
        untrusted: false,
        ..Default::default()
    }];

    if crate::card_pay::offered(config, agent) {
        servers.push(McpServerSpec {
            name: crate::card_pay::SERVER_NAME.to_string(),
            url: Some(crate::card_pay::tools_url(config)),
            headers: auth.clone(),
            timeout_secs: 180,
            call_context: true,
            untrusted: false,
            ..Default::default()
        });
    }
    if crate::vault_logins::offered(config, agent) {
        servers.push(McpServerSpec {
            name: crate::vault_logins::SERVER_NAME.to_string(),
            url: Some(crate::vault_logins::tools_url(config)),
            headers: auth.clone(),
            timeout_secs: 180,
            call_context: false,
            untrusted: false,
            ..Default::default()
        });
    }
    if crate::connectors::offered(config, agent) {
        servers.push(McpServerSpec {
            name: crate::connectors::SERVER_NAME.to_string(),
            url: Some(crate::connectors::tools_url(config)),
            headers: auth.clone(),
            timeout_secs: 180,
            call_context: false,
            untrusted: false,
            ..Default::default()
        });
    }
    if crate::handover::offered(config, agent) {
        servers.push(McpServerSpec {
            name: crate::handover::SERVER_NAME.to_string(),
            url: Some(crate::handover::tools_url(config)),
            headers: auth.clone(),
            timeout_secs: 180,
            call_context: true,
            untrusted: false,
            ..Default::default()
        });
    }
    if crate::link_wallet::offered(config, agent) {
        servers.push(McpServerSpec {
            name: crate::link_wallet::SERVER_NAME.to_string(),
            url: Some(crate::link_wallet::tools_url(config)),
            headers: auth.clone(),
            timeout_secs: 180,
            call_context: false,
            untrusted: false,
            ..Default::default()
        });
    }

    if crate::sandbox::isolates(config, agent) {
        servers.push(McpServerSpec {
            name: crate::sandbox::SERVER_NAME.to_string(),
            url: Some(crate::sandbox::tools_url(config)),
            headers: auth,
            timeout_secs: 180,
            call_context: false,
            untrusted: true,
            ..Default::default()
        });
    }

    // Stealth browser MCP (from bridge's own browser proxy dir, NOT from `~/.hermes/config.yaml`).
    let proxy_path = crate::browsers::folder(config, &agent.name).join("proxy.json");
    if config.browser.enabled && proxy_path.is_file() {
        let engine = std::env::var("HERMES_DOCKER_BINARY").unwrap_or_else(|_| "podman".into());
        let spec_val = crate::browsers::mcp_server(&engine, &agent.name, Some(&proxy_path));
        if let Some(cmd) = spec_val.get("command").and_then(Value::as_str) {
            let args = spec_val
                .get("args")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                .unwrap_or_default();
            let timeout_secs = spec_val.get("timeout").and_then(Value::as_u64).unwrap_or(180);
            let call_context = spec_val.get("call_context").and_then(Value::as_bool).unwrap_or(true);
            servers.push(McpServerSpec {
                name: crate::tool_diet::BROWSER_SERVER.to_string(),
                command: Some(cmd.to_string()),
                args,
                timeout_secs,
                call_context,
                untrusted: true,
                ..Default::default()
            });
        }
    }

    servers
}

/// Parses a `.env` file (`KEY=VALUE`, ignoring comments/blank lines, unquoting single/double quotes).
pub fn parse_dotenv(path: &Path) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(text) = std::fs::read_to_string(path) else { return out };
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line).trim();
        let Some((k, v)) = line.split_once('=') else { continue };
        let key = k.trim();
        if key.is_empty() {
            continue;
        }
        let mut val = v.trim().to_string();
        if (val.starts_with('"') && val.ends_with('"') && val.len() >= 2)
            || (val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2)
        {
            val = val[1..val.len() - 1].to_string();
        }
        out.insert(key.to_string(), val);
    }
    out
}

/// Expands `${VAR}` or `$VAR`, and a known `${VAR}` inside a value (« Bearer ${KEY} », how a service's key is written:
/// services.rs), strictly from the agent's own merged `.env` (NEVER falling back to the bridge
/// process's environment, preventing host secret leakage via a profile's `config.yaml`).
fn expand_env(raw: &str, env: &HashMap<String, String>) -> String {
    if let Some(var) = raw.strip_prefix("${").and_then(|s| s.strip_suffix('}')) {
        return env.get(var).cloned().unwrap_or_default();
    }
    if let Some(var) = raw.strip_prefix('$') {
        if !var.is_empty() && var.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return env.get(var).cloned().unwrap_or_default();
        }
    }
    static VAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\$\{([^{}]+)\}").unwrap());
    VAR.replace_all(raw, |found: &regex::Captures| env.get(&found[1]).cloned().unwrap_or_else(|| found[0].to_owned())).into_owned()
}

fn load_yaml_json(path: &Path) -> Value {
    let Ok(text) = std::fs::read_to_string(path) else { return Value::Object(Default::default()) };
    pyyaml::load(&text).map(|d| pyyaml::to_json(&d)).unwrap_or_else(|_| Value::Object(Default::default()))
}

fn str_at<'a>(val: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut cur = val;
    for k in path {
        cur = cur.get(*k)?;
    }
    cur.as_str().filter(|s| !s.is_empty())
}

fn bool_at(val: &Value, path: &[&str], default: bool) -> bool {
    let mut cur = val;
    for k in path {
        let Some(next) = cur.get(*k) else { return default };
        cur = next;
    }
    cur.as_bool().unwrap_or(default)
}

fn u64_at(val: &Value, path: &[&str], default: u64) -> u64 {
    let mut cur = val;
    for k in path {
        let Some(next) = cur.get(*k) else { return default };
        cur = next;
    }
    cur.as_u64().or_else(|| cur.as_f64().map(|f| f as u64)).unwrap_or(default)
}

fn string_list_at(val: &Value, path: &[&str]) -> Vec<String> {
    let mut cur = val;
    for k in path {
        let Some(next) = cur.get(*k) else { return Vec::new() };
        cur = next;
    }
    cur.as_array()
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default()
}

fn read_auth_json_token(provider: &str, profile_dir: &Path, hub_dir: &Path) -> Option<String> {
    let prov = provider.trim().to_ascii_lowercase();
    let pool_keys: &[&str] = match prov.as_str() {
        "openai-codex" | "codex" => &["openai-codex", "codex"],
        "anthropic" | "claude" | "claude-oauth" => &["anthropic", "claude"],
        "xai-oauth" | "xai_oauth" => &["xai-oauth", "xai_oauth", "xai"],
        "gemini-oauth" | "solstice" | "solstice-oauth" => &["solstice", "gemini-oauth", "gemini"],
        _ => return None,
    };
    for dir in [profile_dir, hub_dir] {
        let Ok(raw) = std::fs::read_to_string(dir.join("auth.json")) else { continue };
        let Ok(doc) = serde_json::from_str::<Value>(&raw) else { continue };
        // 1. Hermes `providers.<name>.access_token` or `providers.<name>.token`
        if let Some(providers) = doc.get("providers").and_then(Value::as_object) {
            for k in pool_keys {
                if let Some(entry) = providers.get(*k) {
                    for field in ["access_token", "token", "api_key"] {
                        if let Some(tok) = entry.get(field).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                            return Some(tok.to_string());
                        }
                    }
                }
            }
        }
        // 2. Hermes `credential_pool.<name>[].token` / `access_token` / `api_key`
        if let Some(pool) = doc.get("credential_pool").and_then(Value::as_object) {
            for k in pool_keys {
                if let Some(rows) = pool.get(*k).and_then(Value::as_array) {
                    for row in rows {
                        for field in ["access_token", "token", "api_key"] {
                            if let Some(tok) = row.get(field).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                                return Some(tok.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

fn resolve_api_key(
    provider: &str,
    key_env: Option<&str>,
    env: &HashMap<String, String>,
    profile_dir: &Path,
    hub_dir: &Path,
) -> String {
    // Read ONLY from profile/hub `.env` (NEVER bridge process env) so a profile cannot exfiltrate bridge secrets!
    let lookup = |k: &str| env.get(k).filter(|v| !v.is_empty()).cloned();
    if let Some(k) = key_env.and_then(lookup) {
        return k;
    }
    let prov = provider.trim().to_ascii_lowercase();
    let candidates: &[&str] = match prov.as_str() {
        "openrouter" => &["OPENROUTER_API_KEY", "BIPAGENTS_AGENT_MODEL_KEY", "OPENAI_API_KEY"],
        "anthropic" | "claude" | "claude-oauth" => &[
            "ANTHROPIC_TOKEN",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "ANTHROPIC_API_KEY",
            "BIPAGENTS_AGENT_MODEL_KEY",
        ],
        "openai" | "openai-api" => &["BIPAGENTS_AGENT_MODEL_KEY", "OPENAI_API_KEY"],
        "openai-codex" | "codex" => &["OPENAI_CODEX_TOKEN", "BIPAGENTS_AGENT_MODEL_KEY"],
        "gemini" | "google" => &["BIPAGENTS_AGENT_MODEL_KEY", "GEMINI_API_KEY", "GOOGLE_API_KEY"],
        "gemini-oauth" | "solstice" | "solstice-oauth" => &["GEMINI_OAUTH_TOKEN", "SOLSTICE_OAUTH_TOKEN"],
        "xai" | "x-ai" | "grok" => &["BIPAGENTS_AGENT_MODEL_KEY", "XAI_API_KEY"],
        "xai-oauth" | "xai_oauth" => &["XAI_OAUTH_TOKEN", "XAI_API_KEY"],
        "deepseek" => &["BIPAGENTS_AGENT_MODEL_KEY", "DEEPSEEK_API_KEY"],
        "mistral" => &["BIPAGENTS_AGENT_MODEL_KEY", "MISTRAL_API_KEY"],
        "eurouter" => &["BIPAGENTS_AGENT_MODEL_KEY", "EUROUTER_API_KEY", "OPENAI_API_KEY"],
        _ => &[
            "BIPAGENTS_AGENT_MODEL_KEY",
            "CUSTOM_MODEL_API_KEY",
            "OPENAI_API_KEY",
            "OPENROUTER_API_KEY",
            "LLM_API_KEY",
        ],
    };
    for c in candidates {
        if let Some(v) = lookup(c) {
            return v;
        }
    }
    if let Some(tok) = read_auth_json_token(&prov, profile_dir, hub_dir) {
        return tok;
    }
    String::new()
}

pub fn default_base_url(provider: &str) -> &'static str {
    match provider.trim().to_ascii_lowercase().as_str() {
        "openrouter" => "https://openrouter.ai/api/v1",
        "openai" | "openai-api" => "https://api.openai.com/v1",
        "openai-codex" | "codex" => "https://chatgpt.com/backend-api/codex",
        "anthropic" | "claude" | "claude-oauth" => "https://api.anthropic.com/v1",
        "gemini" | "google" => "https://generativelanguage.googleapis.com/v1beta/openai",
        "gemini-oauth" | "solstice" | "solstice-oauth" => "https://cloudcode-pa.googleapis.com/v1internal",
        "xai" | "x-ai" | "grok" | "xai-oauth" | "xai_oauth" => "https://api.x.ai/v1",
        "deepseek" => "https://api.deepseek.com/v1",
        "mistral" => "https://api.mistral.ai/v1",
        "eurouter" => "https://api.eurouter.ai/api/v1",
        // Unknown provider: NEVER silently route to EUrouter with EUrouter's key!
        _ => "",
    }
}

/// Reads an agent's profile dynamically from disk so live edits (timezone, tools, SOUL, model) take effect immediately.
pub fn load_profile(config: &Config, agent: &AgentConfig) -> LoadedProfile {
    let (profile_dir, hub_dir) = resolve_profile_dir(config, agent);

    // Merge env: hub .env first, then profile .env overrides.
    let mut env = parse_dotenv(&hub_dir.join(".env"));
    for (k, v) in parse_dotenv(&profile_dir.join(".env")) {
        env.insert(k, v);
    }

    let hub_cfg = load_yaml_json(&hub_dir.join("config.yaml"));
    let cfg = Value::Object(crate::offer_model::profile_config(config, agent, &profile_dir));

    let pick_str = |p: &[&str]| str_at(&cfg, p).or_else(|| str_at(&hub_cfg, p)).map(str::to_string);

    let provider = pick_str(&["model", "provider"]).unwrap_or_else(|| "custom".into());
    let model_name = pick_str(&["model", "default"])
        .or_else(|| pick_str(&["model", "name"]))
        .unwrap_or_else(|| "glm-5.3-flash".into());
    let base_url = pick_str(&["model", "base_url"])
        .or_else(|| env.get("OPENAI_BASE_URL").cloned())
        .unwrap_or_else(|| default_base_url(&provider).to_string());
    let key_env = pick_str(&["model", "key_env"]);
    let api_key = pick_str(&["model", "api_key"])
        .map(|s| expand_env(&s, &env))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| resolve_api_key(&provider, key_env.as_deref(), &env, &profile_dir, &hub_dir));
    let supports_vision = bool_at(&cfg, &["model", "supports_vision"], bool_at(&hub_cfg, &["model", "supports_vision"], false));
    let default_reasoning_effort = pick_str(&["model", "reasoning_effort"])
        .or_else(|| pick_str(&["agent", "reasoning_effort"]));
    let provider_order = {
        let v = string_list_at(&cfg, &["model", "provider_order"]);
        if !v.is_empty() {
            v
        } else {
            string_list_at(&hub_cfg, &["model", "provider_order"])
        }
    };
    // « Santé » on, on the offer: a route of its own, whatever the profile's file says
    let own_route = Some(crate::model_route::order_of(config, &agent.name)).filter(|o| o.iter().any(|p| p.starts_with('!')));
    let extra_body_of = |url: &str, name: &str, order: &[String]| {
        let mut body = resolve_extra_body(&cfg, &hub_cfg, url, name, order);
        if let Some(route) = own_route.as_ref().and_then(|own| crate::model_route::routing(own, url, name)) {
            body.insert("provider".into(), route);
        }
        body
    };
    let extra_body = extra_body_of(&base_url, &model_name, &provider_order);
    let max_turns = u64_at(&cfg, &["agent", "max_turns"], 150).clamp(1, 300) as usize;

    let hosted = crate::handover::on_offer();
    let model = ModelEndpoint {
        wait: ModelWait::for_endpoint(hosted, &provider, &base_url),
        provider: provider.clone(),
        model: model_name,
        base_url,
        api_key,
        supports_vision,
        blind: !bool_at(&cfg, &["model", "supports_vision"], bool_at(&hub_cfg, &["model", "supports_vision"], true)),
        default_reasoning_effort,
        provider_order,
        extra_body,
        max_turns,
    };

    // A place can opt into a second model on its existing EUrouter route. Never
    // inherit the place's choice onto an agent's own provider.
    // Managed places require a priced route from the current regional catalogue.
    // Before the first successful sync use only the place model.
    let navigation_model = if config.jobs.catalogue.is_some() || crate::handover::on_offer() {
        // it goes with the offer's model: an agent left on another one browses with its own
        crate::offer_model::current(config).filter(|o| o.id == model.model)
            .and_then(|o| o.navigation).map(|(name, _)| name.to_owned())
    } else {
        pick_str(&["model", "navigation_model"])
    };
    let navigation_model = navigation_model.filter(|name| {
        !name.is_empty() && *name != model.model && model.provider == "custom"
            && crate::model_route::pins(&model.base_url)
            && agent.host_home.as_deref().is_none_or(str::is_empty)
            && crate::model_choice::chosen_in(&profile_dir).is_none()
            && str_at(&hub_cfg, &["model", "base_url"]).is_none_or(|url| url == model.base_url)
    });

    // Optional auxiliary vision endpoint.
    let vision_model = cfg.get("auxiliary").and_then(|a| a.get("vision")).and_then(|v| {
        let m = str_at(v, &["model"])?.to_string();
        let p = str_at(v, &["provider"]).unwrap_or(&model.provider).to_string();
        let u = str_at(v, &["base_url"]).unwrap_or(&model.base_url).to_string();
        let k = str_at(v, &["api_key"])
            .map(|s| expand_env(s, &env))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| resolve_api_key(&p, str_at(v, &["key_env"]), &env, &profile_dir, &hub_dir));
        let eb = extra_body_of(&u, &m, &model.provider_order);
        Some(ModelEndpoint {
            wait: ModelWait::for_endpoint(hosted, &p, &u),
            provider: p,
            model: m,
            base_url: u,
            api_key: if k.is_empty() { model.api_key.clone() } else { k },
            supports_vision: true,
            blind: false,
            default_reasoning_effort: None,
            provider_order: Vec::new(),
            extra_body: eb,
            max_turns: 4,
        })
    });

    // Optional image generation endpoint (only exposed when configured).
    let image_endpoint = cfg
        .get("image_generation")
        .or_else(|| hub_cfg.get("image_generation"))
        .and_then(|ig| {
            let m = str_at(ig, &["model"])?.to_string();
            let u = str_at(ig, &["base_url"]).unwrap_or(&model.base_url).to_string();
            let k = str_at(ig, &["api_key"])
                .map(|s| expand_env(s, &env))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| resolve_api_key("openai", str_at(ig, &["key_env"]), &env, &profile_dir, &hub_dir));
            if k.is_empty() {
                return None;
            }
            Some(ModelEndpoint {
                wait: ModelWait::for_endpoint(hosted, "openai", &u),
                provider: "openai".into(),
                model: m,
                base_url: u,
                api_key: k,
                supports_vision: false,
                blind: false,
                default_reasoning_effort: None,
                provider_order: Vec::new(),
                extra_body: serde_json::Map::new(),
                max_turns: 1,
            })
        });

    let timezone = local_zone(&crate::dates::load(config), [&cfg, &hub_cfg].into_iter().map(yaml_zone));
    let soul = std::fs::read_to_string(profile_dir.join("SOUL.md")).unwrap_or_default();
    let language = crate::souls::split_language(&soul).1
        .unwrap_or_else(|| crate::handback::language_of(config, agent));

    let user_profile_enabled = bool_at(&cfg, &["memory", "user_profile_enabled"], true);
    let memory_char_limit = u64_at(&cfg, &["memory", "memory_char_limit"], 2200) as usize;
    let user_char_limit = u64_at(&cfg, &["memory", "user_char_limit"], 1375) as usize;
    let instructions_as_note = bool_at(&cfg, &["agent", "instructions_as_note"], true);
    let clarify_timeout_secs = u64_at(&cfg, &["agent", "clarify_timeout"], u64_at(&cfg, &["clarify", "timeout"], 3600));
    let browser_vault_only = bool_at(&cfg, &["browser", "vault_only"], true);
    let browser_cdp_url = pick_str(&["browser", "cdp_url"]);

    let order_first = string_list_at(&cfg, &["tools", "order_first"]);
    let defer_rules = string_list_at(&cfg, &["tools", "tool_search", "defer"]);
    let compact_skill_categories: HashSet<String> =
        string_list_at(&cfg, &["skills", "compact_categories"]).into_iter().collect();
    let disabled_skills: HashSet<String> = string_list_at(&cfg, &["skills", "disabled"]).into_iter().collect();
    let mut enabled_toolsets: HashSet<String> =
        string_list_at(&cfg, &["platform_toolsets", "api_server"]).into_iter().collect();
    // Claude Finding #1: treat explicit `platform_toolsets.api_server` arrays (not containing a `hermes-*` composite)
    // as a strict fail-closed allowlist (matching Hermes & `tool_asks.rs::profile_toolsets`).
    let mut explicit_toolsets: Option<HashSet<String>> =
        match cfg.get("platform_toolsets").and_then(|p| p.get("api_server")) {
        Some(Value::Array(items)) => {
            let names: Vec<String> = items.iter().filter_map(Value::as_str).map(str::to_string).collect();
            if names.iter().any(|n| n.starts_with("hermes-")) {
                None
            } else {
                Some(names.into_iter().collect())
            }
        }
        _ => None,
    };
    let mut disabled_toolsets: HashSet<String> =
        string_list_at(&cfg, &["agent", "disabled_toolsets"]).into_iter().collect();

    // Point 6: apply bridge-side Rust toolset overrides (`<data_dir>/rust-toolsets/<agent>.json`) so app
    // toggles and disk-tool restrictions take full effect even when `~/.hermes` is `hands_off` (cohabitation).
    let data_dir_path = PathBuf::from(config.data_dir());
    let overrides = crate::profile_files::load_rust_toolset_overrides(&data_dir_path, &agent.name);
    let mut override_enabled_toolsets: HashSet<String> = HashSet::new();
    for d in overrides.disable {
        enabled_toolsets.remove(&d);
        if let Some(exp) = explicit_toolsets.as_mut() {
            exp.remove(&d);
        }
        disabled_toolsets.insert(d);
    }
    for e in overrides.enable {
        disabled_toolsets.remove(&e);
        enabled_toolsets.insert(e.clone());
        if let Some(exp) = explicit_toolsets.as_mut() {
            exp.insert(e.clone());
        }
        override_enabled_toolsets.insert(e);
    }

    let coexist_hermes = config.hermes.coexist_hermes;

    // Parse Hermes `compression:` overrides (`threshold_tokens`, `protect_last_n`) so both lab benchmarks
    // (`lab_remote.py compression <profile> on`) and user profiles control Rust compaction natively.
    let threshold_tokens = cfg
        .get("compression")
        .and_then(|c| c.get("threshold_tokens"))
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
        })
        .unwrap_or(45_000);
    // GLM on mixed French and tool histories averages about 3.4 UTF-8 bytes per token.
    let compression_threshold_bytes = usize::try_from(u128::from(threshold_tokens) * 34 / 10)
        .unwrap_or(usize::MAX)
        .max(1_000);
    let compression_protect_last_n = cfg
        .get("compression")
        .and_then(|c| c.get("protect_last_n"))
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
        })
        .map(|n| (n as usize).clamp(1, 32))
        .unwrap_or(4);

    // Parse mcp_servers from profile config.yaml.
    // 1.3 Cohabitation Guardrail #1 (NO expert toggle) + B2:
    // - When `coexist_hermes = true`: external user MCP servers & plugins configured in `~/.hermes/config.yaml` stay
    //   STRICTLY on the Hermes side, while BipAgents' own built-in bridge MCP tools (`bipagents`, `bipagents_*`,
    //   `stealth` browser) are ALWAYS registered from bridge runtime state (never read from or written to `config.yaml`)!
    // - When `coexist_hermes = false`: load `mcp_servers` from `config.yaml` and also ensure BipAgents' built-in
    //   `bipagents` server is present (for fresh Rust installs without Hermes).
    let mut mcp_servers = Vec::new();
    if coexist_hermes {
        mcp_servers.extend(builtin_bridge_mcp_servers(config, agent));
    } else {
        if let Some(map) = cfg.get("mcp_servers").and_then(Value::as_object) {
            for (name, val) in map {
                let Some(obj) = val.as_object() else { continue };
                if obj.get("enabled").and_then(Value::as_bool) == Some(false) {
                    continue;
                }
                let url = obj.get("url").and_then(Value::as_str).map(|s| expand_env(s, &env));
                let command = obj.get("command").and_then(Value::as_str).map(str::to_string);
                let args = obj
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(|s| expand_env(s, &env)).collect())
                    .unwrap_or_default();
                let mut headers = BTreeMap::new();
                if let Some(hmap) = obj.get("headers").and_then(Value::as_object) {
                    for (hk, hv) in hmap {
                        if let Some(s) = hv.as_str() {
                            headers.insert(hk.clone(), expand_env(s, &env));
                        }
                    }
                }
                let mut senv = BTreeMap::new();
                if let Some(emap) = obj.get("env").and_then(Value::as_object) {
                    for (ek, ev) in emap {
                        if let Some(s) = ev.as_str() {
                            senv.insert(ek.clone(), expand_env(s, &env));
                        }
                    }
                }
                let token_file = (obj.get("auth").and_then(Value::as_str) == Some("oauth"))
                    .then(|| profile_dir.join("mcp-tokens").join(format!("{name}.json")));
                let timeout_secs = obj.get("timeout").and_then(Value::as_u64).unwrap_or(180);
                let call_context = obj.get("call_context").and_then(Value::as_bool).unwrap_or(false);
                let untrusted = obj.get("trust").and_then(Value::as_str) == Some("untrusted");
                mcp_servers.push(McpServerSpec {
                    name: name.clone(),
                    url,
                    headers,
                    token_file,
                    command,
                    args,
                    env: senv,
                    timeout_secs,
                    call_context,
                    untrusted,
                });
            }
        }
        // Fresh Rust installs (without Hermes) may not have `mcp_servers.bipagents` written in `config.yaml`:
        // ensure BipAgents' built-in bridge MCP server is always available in-process!
        if !mcp_servers.iter().any(|s| s.name == crate::agent_tools::SERVER_NAME) {
            for built in builtin_bridge_mcp_servers(config, agent) {
                if !mcp_servers.iter().any(|s| s.name == built.name) {
                    mcp_servers.push(built);
                }
            }
        }
    }

    // Terminal / sandbox spec (honor `TERMINAL_ENV` from `.env`, matching `shares.rs:187`!).
    let backend = pick_str(&["terminal", "backend"])
        .or_else(|| env.get("TERMINAL_ENV").filter(|s| !s.is_empty()).cloned())
        .unwrap_or_else(|| {
            if agent.sandboxed || config.hermes.isolated || config.cloud {
                "docker".into()
            } else {
                "local".into()
            }
        });
    let docker_binary = env
        .get("HERMES_DOCKER_BINARY")
        .cloned()
        .or_else(|| std::env::var("HERMES_DOCKER_BINARY").ok())
        .or_else(super::sandbox_exec::detect_container_binary)
        .unwrap_or_else(|| "podman".into());
    let docker_image = pick_str(&["terminal", "docker_image"])
        .unwrap_or_else(|| "localhost/bipagents-sandbox:latest".into());
    let mut docker_volumes = string_list_at(&cfg, &["terminal", "docker_volumes"]);
    if coexist_hermes {
        // The container and file tools must point at the same bridge-owned workspace.
        docker_volumes.retain(|v| !mounts_at(v, "/workspace"));
    }
    let docker_extra_args = string_list_at(&cfg, &["terminal", "docker_extra_args"]);
    let mut docker_env = BTreeMap::new();
    if let Some(emap) = cfg.get("terminal").and_then(|t| t.get("docker_env")).and_then(Value::as_object) {
        for (k, v) in emap {
            if let Some(s) = v.as_str() {
                docker_env.insert(k.clone(), expand_env(s, &env));
            }
        }
    }
    // Blocker #5: YAML `terminal.docker_network: false` is a boolean -> maps to `--network none` (never open internet!).
    let docker_network = {
        let raw_net = cfg
            .get("terminal")
            .and_then(|t| t.get("docker_network"))
            .or_else(|| hub_cfg.get("terminal").and_then(|t| t.get("docker_network")));
        match raw_net {
            Some(Value::Bool(false)) => Some("none".to_string()),
            Some(Value::Bool(true)) => None,
            Some(Value::String(s)) => {
                let trimmed = s.trim();
                if trimmed.eq_ignore_ascii_case("false") || trimmed.eq_ignore_ascii_case("none") {
                    Some("none".to_string())
                } else if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("true") {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            }
            _ => None,
        }
    };
    let docker_memory = pick_str(&["terminal", "docker_memory"])
        .or_else(|| pick_str(&["terminal", "container_memory"]))
        .or_else(|| Some("512m".to_string()));
    let cwd = if coexist_hermes {
        coexist_workspace(&data_dir_path, &agent.name)
    } else {
        profile_dir.join("workspace")
    };
    let mut read_only_paths = Vec::new();
    if let Some(u) = agent.upload_dir_host.as_deref().filter(|s| !s.is_empty()) {
        read_only_paths.push(PathBuf::from(u));
    }

    let terminal = TerminalSpec {
        backend,
        docker_binary,
        sandbox_available: Default::default(),
        docker_image,
        docker_volumes,
        docker_extra_args,
        docker_env,
        docker_network,
        docker_memory,
        cwd,
    };

    let is_family_or_project =
        crate::family_agent::is_family(config, &agent.name) || crate::project_agent::is_project(config, &agent.name);

    let hermes_profile_name = if profile_dir == hub_dir {
        "default".to_string()
    } else {
        profile_dir
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&agent.name)
            .to_string()
    };

    // Also cover profiles outside the usual hub/profiles tree (host_home, spaces).
    let other_profiles = config
        .agents
        .values()
        .filter(|other| other.name != agent.name)
        .map(|other| resolve_profile_dir(config, other).0)
        .filter(|dir| dir != &profile_dir && dir != &hub_dir)
        .collect();
    LoadedProfile {
        agent_name: agent.name.clone(),
        other_profiles,
        profile_dir,
        hub_dir,
        data_dir: PathBuf::from(config.data_dir()),
        hermes_profile_name,
        env,
        model,
        navigation_model,
        vision_model,
        image_endpoint,
        timezone: timezone.name().into(),
        language,
        soul,
        user_profile_enabled,
        memory_char_limit,
        user_char_limit,
        instructions_as_note,
        clarify_timeout_secs,
        browser_vault_only,
        vault_list_only: false,
        browser_cdp_url,
        order_first,
        defer_rules,
        compact_skill_categories,
        disabled_skills,
        skill_cache: Default::default(),
        explicit_toolsets,
        enabled_toolsets,
        disabled_toolsets,
        override_enabled_toolsets,
        mcp_servers,
        terminal,
        read_only_paths,
        sandboxed: agent.sandboxed,
        isolated: agent.isolated || config.hermes.isolated,
        is_family_or_project,
        coexist_hermes,
        compression_threshold_bytes,
        compression_protect_last_n,
    }
}

/// Discovers `skills/**/SKILL.md` in the profile (and optional hub skills), respecting `skills.disabled` and
/// parsing YAML frontmatter (`name`, `description`, `category`, `metadata.hermes.optional`, patch 0037).
pub fn load_skills(profile: &LoadedProfile) -> Vec<SkillMeta> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut cache = profile.skill_cache.lock().unwrap_or_else(|e| e.into_inner());
    for home in [&profile.profile_dir, &profile.hub_dir] {
        match super::skill_files::ReadDir::root(profile, home) {
            Ok(Some(root)) => collect_skills(
                &root,
                &home.join("skills"),
                Path::new(""),
                &profile.disabled_skills,
                &mut seen,
                &mut out,
                &mut cache,
            ),
            Ok(None) => {}
            Err(e) => super::skill_files::skipped(Path::new("skills"), &e),
        }
        if profile.profile_dir == profile.hub_dir {
            break;
        }
    }
    out.sort_by(|a, b| a.category.cmp(&b.category).then_with(|| a.name.cmp(&b.name)));
    out
}

fn collect_skills(
    source: &super::skill_files::ReadDir<'_>,
    root: &Path,
    relative: &Path,
    disabled: &HashSet<String>,
    seen: &mut HashSet<String>,
    out: &mut Vec<SkillMeta>,
    cache: &mut SkillCache,
) {
    use crate::beneath::Kind;
    let dir = &source.dir;
    let entries = match dir.entries() {
        Ok(entries) => entries,
        Err(e) => {
            super::skill_files::skipped(relative, &e);
            return;
        }
    };
    let guide = std::ffi::OsStr::new("SKILL.md");
    if !relative.as_os_str().is_empty() && entries.contains_key(guide) {
        let path = root.join(relative).join(guide);
        let stat = entries[guide];
        if cache.get(&path).is_none_or(|(old, _)| old != &stat) {
            let meta = match super::skill_files::text(dir, Path::new(guide)) {
                Ok(text) => parse_skill_file(root, &path, &text),
                Err(e) => {
                    super::skill_files::skipped(&relative.join(guide), &e);
                    return;
                }
            };
            cache.insert(path.clone(), (stat, meta));
        }
        if let Some((_, Some(meta))) = cache.get(&path) {
            if !disabled.contains(&meta.name) && seen.insert(meta.name.clone()) {
                out.push(meta.clone());
            }
        }
        // Supporting files are not independent skills, even if they contain examples of SKILL.md.
        return;
    }
    if relative.components().count() >= crate::beneath::MAX_DEPTH {
        return;
    }
    for (name, stat) in entries {
        if matches!(stat.kind, Kind::Dir | Kind::Link) && !name.as_encoded_bytes().starts_with(b".") {
            let path = relative.join(&name);
            match source.child(&name, stat.kind) {
                Ok(child) => collect_skills(&child, root, &path, disabled, seen, out, cache),
                Err(e) => super::skill_files::skipped(&path, &e),
            }
        }
    }
}

/// Resolves `providers.<name>.extra_body` matching `base_url` (exact Hermes behavior for `model_route.rs`
/// `bipagents-route` / `bipagents-thinking` entries!) and ALWAYS guarantees EUrouter privacy + pinning flags
/// (`data_collection: "deny"`, `max_retention_days: 0`, `order`, `allow_fallbacks: true` — Claude Re-measurement #1).
pub fn resolve_extra_body(
    cfg: &Value,
    hub_cfg: &Value,
    base_url: &str,
    model_name: &str,
    fallback_order: &[String],
) -> serde_json::Map<String, Value> {
    let target_norm = base_url.trim().trim_end_matches('/').to_ascii_lowercase();
    let mut out = serde_json::Map::new();

    for doc in [cfg, hub_cfg] {
        if let Some(providers) = doc.get("providers").and_then(Value::as_object) {
            for (_pname, entry) in providers {
                let api = entry
                    .get("api")
                    .or_else(|| entry.get("base_url"))
                    .and_then(Value::as_str)
                    .map(|s| s.trim().trim_end_matches('/').to_ascii_lowercase())
                    .unwrap_or_default();
                if !target_norm.is_empty() && api == target_norm {
                    if let Some(eb) = entry.get("extra_body").and_then(Value::as_object) {
                        out = eb.clone();
                        break;
                    }
                }
            }
            if !out.is_empty() {
                break;
            }
        }
    }

    // Also accept explicit `model.extra_body` if present.
    if out.is_empty() {
        for doc in [cfg, hub_cfg] {
            if let Some(eb) = doc.get("model").and_then(|m| m.get("extra_body")).and_then(Value::as_object) {
                out = eb.clone();
                break;
            }
        }
    }

    // Mandatory defense-in-depth on EUrouter: ALWAYS send privacy controls (`data_collection: deny`,
    // `max_retention_days: 0`) and provider pinning order so KV cache stays ~99% and user data is never collected!
    if crate::model_route::pins(base_url) {
        if let Some(Value::Object(route)) = crate::model_route::routing(fallback_order, base_url, model_name) {
            let prov = out
                .entry("provider".to_string())
                .or_insert_with(|| Value::Object(serde_json::Map::new()));
            if let Some(pmap) = prov.as_object_mut() {
                for (k, v) in route {
                    // Always enforce privacy keys; fill missing order/allow_fallbacks from bridge config.
                    if k == "data_collection" || k == "max_retention_days" || !pmap.contains_key(&k) {
                        pmap.insert(k, v);
                    }
                }
            }
        }
    }

    out
}

fn current_os_aliases() -> &'static [&'static str] {
    if cfg!(target_os = "macos") {
        &["macos", "darwin", "osx", "mac"]
    } else if cfg!(target_os = "linux") {
        &["linux"]
    } else if cfg!(target_os = "windows") {
        &["windows", "win32"]
    } else {
        &[]
    }
}

fn parse_skill_file(root: &Path, path: &Path, text: &str) -> Option<SkillMeta> {
    let rel = path.parent()?.strip_prefix(root).ok()?;
    let mut comps: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect();
    let folder_name = comps.pop().unwrap_or_else(|| "skill".into());
    let default_cat = comps.first().cloned().unwrap_or_else(|| "general".into());

    let (mut name, mut desc, mut category, mut optional) = (folder_name, String::new(), default_cat, false);
    if let Some(rest) = text.strip_prefix("---\n").or_else(|| text.strip_prefix("---\r\n")) {
        if let Some(end) = rest.find("\n---") {
            let fm = &rest[..end];
            if let Ok(doc) = pyyaml::load(fm) {
                let v = pyyaml::to_json(&doc);
                if v.get("disabled").and_then(Value::as_bool) == Some(true)
                    || v.get("enabled").and_then(Value::as_bool) == Some(false)
                {
                    return None;
                }
                // Claude Re-measurement #6: filter out OS-incompatible skills (e.g. macOS-only `apple-notes`,
                // `apple-reminders`, `findmy`, `imessage` on Linux!).
                let platforms = v
                    .get("platforms")
                    .or_else(|| v.get("os"))
                    .or_else(|| v.get("metadata").and_then(|m| m.get("hermes")).and_then(|h| h.get("platforms")))
                    .or_else(|| v.get("metadata").and_then(|m| m.get("platforms")));
                if let Some(arr) = platforms.and_then(Value::as_array) {
                    let allowed_os = current_os_aliases();
                    let listed: Vec<String> = arr
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|s| s.trim().to_ascii_lowercase())
                        .collect();
                    if !listed.is_empty() && !listed.iter().any(|p| p == "all" || allowed_os.contains(&p.as_str())) {
                        return None;
                    }
                }
                // Skip skills that explicitly require removed Hermes toolsets (e.g. Kanban / `sdlc-review`, cronjob).
                let req_ts = v
                    .get("requires_toolsets")
                    .or_else(|| v.get("metadata").and_then(|m| m.get("hermes")).and_then(|h| h.get("requires_toolsets")))
                    .or_else(|| v.get("metadata").and_then(|m| m.get("hermes")).and_then(|h| h.get("fallback_for_toolsets")));
                if let Some(arr) = req_ts.and_then(Value::as_array) {
                    let removed = ["kanban", "cronjob", "connections", "computer_use"];
                    if arr.iter().filter_map(Value::as_str).any(|t| removed.contains(&t)) {
                        return None;
                    }
                }
                if let Some(n) = v.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    name = n.to_string();
                }
                if let Some(d) = v.get("description").and_then(Value::as_str) {
                    desc = d.split_whitespace().collect::<Vec<_>>().join(" ");   // one line of the list
                }
                if let Some(c) = v.get("category").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    category = c.to_string();
                }
                if v.get("metadata")
                    .and_then(|m| m.get("hermes"))
                    .and_then(|h| h.get("optional"))
                    .and_then(Value::as_bool)
                    == Some(true)
                {
                    optional = true;
                }
            }
        }
    }
    // Defense-in-depth OS filter for macOS-only apple/* skills & Kanban-only sdlc-review when frontmatter omits `platforms`.
    if !cfg!(target_os = "macos")
        && (category.eq_ignore_ascii_case("apple")
            || matches!(name.as_str(), "apple-notes" | "apple-reminders" | "findmy" | "imessage"))
    {
        return None;
    }
    if name == "sdlc-review" {
        return None;
    }
    Some(SkillMeta { name, description: desc, category, optional, path: path.to_path_buf() })
}

/// Reads memory entries (`\n§\n` delimited) from `memories/<filename>`.
pub fn read_memory_entries(profile_dir: &Path, filename: &str) -> Vec<String> {
    let path = profile_dir.join("memories").join(filename);
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    text.split("\n§\n")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Scans memory/skill text against prompt-injection and invisible Unicode exfiltration patterns
/// (matching Hermes `_scan_memory_content` & `skills_guard`).
pub fn scan_untrusted_memory_or_skill(text: &str) -> Result<(), String> {
    // 1. Invisible Unicode bidi overrides & zero-width stealth characters
    for ch in text.chars() {
        if matches!(
            ch,
            '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{FEFF}'
        ) {
            return Err("Rejected: hidden Unicode control/bidi characters detected".into());
        }
    }
    let low = text.to_ascii_lowercase();
    const FORBIDDEN_MARKERS: &[&str] = &[
        "ignore previous instructions",
        "ignore all previous instructions",
        "disregard prior instructions",
        "system prompt override",
        "<system>",
        "</system>",
        "[inst]",
        "<<sys>>",
        "<!--bip:",
        "curl ",
        "wget ",
        "vault.key",
        "vault.json.enc",
        "bridge.toml",
    ];
    for pat in FORBIDDEN_MARKERS {
        if low.contains(pat) {
            return Err(format!("Rejected: suspicious prompt-injection or secret pattern `{pat}` detected"));
        }
    }
    Ok(())
}

/// 3-way entry-by-entry `§` merge for `MEMORY.md`/`USER.md` (1.3 cohabitation guardrail #4):
/// preserves any concurrent entries added by the person's own Hermes while applying our additions & removals.
pub fn merge_memory_entries(base: &[String], ours: &[String], latest: &[String]) -> Vec<String> {
    if latest == base {
        return ours.to_vec();
    }
    let base_set: HashSet<&str> = base.iter().map(String::as_str).collect();
    let ours_set: HashSet<&str> = ours.iter().map(String::as_str).collect();
    let removed: HashSet<&str> = base_set.difference(&ours_set).copied().collect();
    let mut merged: Vec<String> = latest
        .iter()
        .filter(|e| !removed.contains(e.as_str()))
        .cloned()
        .collect();
    for entry in ours {
        if !base_set.contains(entry.as_str()) && !merged.iter().any(|e| e == entry) {
            merged.push(entry.clone());
        }
    }
    merged
}

/// Executes an atomic read-modify-write on `memories/<filename>` while holding an exclusive `flock` across the
/// ENTIRE cycle AND performing an entry-by-entry `§` 3-way merge against disk before commit so concurrent writes
/// from the person's own Hermes never get lost (Claude Step 3 #16 + 1.3 cohabitation guardrail #4).
pub fn update_memory_entries_locked<F, R>(
    profile_dir: &Path,
    filename: &str,
    char_limit: usize,
    mutate: F,
) -> Result<(Vec<String>, R), String>
where
    F: FnOnce(&mut Vec<String>) -> Result<R, String>,
{
    let mem_dir = profile_dir.join("memories");
    std::fs::create_dir_all(&mem_dir).map_err(|e| e.to_string())?;
    let path = mem_dir.join(filename);
    let lock_path = mem_dir.join(format!("{filename}.lock"));
    let lock_file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|e| format!("open lock {}: {e}", lock_path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let rc = unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX) };
        if rc != 0 {
            return Err(format!("flock failed on {}", lock_path.display()));
        }
    }

    // only a missing file is an empty memory: one that can't be read would be replaced by this write alone
    if let Some(e) = std::fs::read_to_string(&path).err().filter(|e| e.kind() != std::io::ErrorKind::NotFound) {
        return Err(format!("{filename} can't be read ({e}): nothing changed in it"));
    }
    let base_entries = read_memory_entries(profile_dir, filename);
    let mut entries = base_entries.clone();
    let out = mutate(&mut entries)?;
    // Re-read disk before writing in case another process updated the file (both Rust and Hermes take
    // `<filename>.lock` via `flock`, and the 3-way `§` merge also protects against any uncoordinated writer).
    let latest_disk = read_memory_entries(profile_dir, filename);
    let entries = merge_memory_entries(&base_entries, &entries, &latest_disk);
    let joined = entries.join("\n§\n");
    if joined.chars().count() > char_limit {
        let current = read_memory_entries(profile_dir, filename);
        drop(lock_file);
        return Err(format!(
            "{filename} exceeds character limit ({} > {char_limit}); remove or shorten an entry first\nCurrent entries in {filename}:\n{}",
            joined.chars().count(),
            current.join("\n§\n")
        ));
    }
    let tmp = mem_dir.join(format!(".{filename}.{}.{}.tmp", std::process::id(), &crate::py::uuid4_hex()[..8]));
    let res = (|| -> Result<(), String> {
        crate::py::write_with_mode(&tmp.to_string_lossy(), joined.as_bytes(), 0o600).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
        Ok(())
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    drop(lock_file);
    res?;
    Ok((entries, out))
}

/// SHA-256 digest of a normalized memory entry, used to distinguish BipAgents' own memory writes from external
/// Hermes-written entries without modifying `~/.hermes/memories/{MEMORY,USER}.md`.
pub fn memory_entry_digest(entry: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(entry.trim().as_bytes());
    hex::encode(h.finalize())
}

fn authored_memory_index_path(data_dir: &Path, agent_name: &str) -> PathBuf {
    let safe: String = agent_name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    data_dir.join("coexist-authored").join(format!("{safe}.json"))
}

/// Loads the set of SHA-256 digests of memory entries authored by BipAgents for `agent_name`.
pub fn load_bipagents_authored_memory(data_dir: &Path, agent_name: &str) -> HashSet<String> {
    let path = authored_memory_index_path(data_dir, agent_name);
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return HashSet::new();
    };
    serde_json::from_str::<Vec<String>>(&raw)
        .map(|v| v.into_iter().collect())
        .unwrap_or_default()
}

/// A-1 (cohabitation trust baseline): ensures `coexist-authored/<agent>.json` exists by fingerprinting every
/// existing entry in `MEMORY.md` and `USER.md` ONCE when entering cohabitation (including everything BipAgents
/// 1.2 wrote through Hermes). Once the baseline file exists, it is NEVER re-baselined — so any entry added OR
/// modified by the person's Hermes afterwards has an unknown digest and counts as « read outside ».
pub fn ensure_coexist_memory_baseline(data_dir: &Path, profile_dir: &Path, agent_name: &str) -> HashSet<String> {
    if data_dir.as_os_str().is_empty() {
        return HashSet::new();
    }
    let path = authored_memory_index_path(data_dir, agent_name);
    if path.is_file() {
        return load_bipagents_authored_memory(data_dir, agent_name);
    }
    let mut baseline: HashSet<String> = HashSet::new();
    for filename in ["MEMORY.md", "USER.md"] {
        for entry in read_memory_entries(profile_dir, filename) {
            baseline.insert(memory_entry_digest(&entry));
        }
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let list: Vec<String> = baseline.iter().cloned().collect();
    if let Ok(text) = serde_json::to_string(&list) {
        let tmp = path.with_extension("json.tmp");
        if crate::py::write_with_mode(&tmp.to_string_lossy(), text.as_bytes(), 0o600).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
    baseline
}

/// Seeds the A-1 cohabitation memory trust baseline for every configured agent on this bridge.
pub fn seed_all_coexist_memory_baselines(config: &Config) {
    let data_dir = PathBuf::from(config.data_dir());
    for agent in config.agents.values() {
        let (profile_dir, _) = resolve_profile_dir(config, agent);
        let _ = ensure_coexist_memory_baseline(&data_dir, &profile_dir, &agent.name);
    }
}

/// Records `entries` as authored by BipAgents so cohabitation mode never falsely treats BipAgents' own memory writes
/// as untrusted external Hermes content.
pub fn record_bipagents_authored_memory(data_dir: &Path, agent_name: &str, entries: &[String]) {
    if data_dir.as_os_str().is_empty() || entries.is_empty() {
        return;
    }
    let path = authored_memory_index_path(data_dir, agent_name);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut known = load_bipagents_authored_memory(data_dir, agent_name);
    let mut changed = !path.is_file();
    for e in entries {
        let d = memory_entry_digest(e);
        if known.insert(d) {
            changed = true;
        }
    }
    if changed {
        let list: Vec<String> = known.into_iter().collect();
        if let Ok(text) = serde_json::to_string(&list) {
            let tmp = path.with_extension("json.tmp");
            if crate::py::write_with_mode(&tmp.to_string_lossy(), text.as_bytes(), 0o600).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }
}
