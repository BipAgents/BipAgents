//! Tool registry, prompt-cache-safe ordering (`tools.order_first`, patch 0022), selective deferral
//! (`tools.tool_search.defer` with `!name`, patch 0009), previously-called deferred tool retention (patch 0035),
//! `guest_turn` fail-closed filtering (patch 0018), `closed_tools` enforcement (patch 0024), and vault-secret
//! scrubbing on ALL tool outputs (patch 0013).

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{json, Map, Value};

use super::profile::LoadedProfile;

/// Native tools permitted inside a `guest_turn` alongside explicitly listed `mcp__*` tools (patch 0018).
pub const GUEST_NATIVE_TOOLS: &[&str] = &["web_search"];
pub const MAX_GUEST_TOOLS: usize = 64;
pub const MAX_CLOSED_TOOLS: usize = 128;
pub const REDACTED_SECRET: &str = "«redacted-vault-secret»";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolSource {
    Builtin,
    InternalMcp { server: String, path: String, tool_name: String },
    StealthBrowser { tool_name: String },
    ExternalMcp { server: String, url: String, tool_name: String },
}

#[derive(Debug, Clone)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub source: ToolSource,
    pub untrusted: bool,
    /// MCP `annotations.readOnlyHint` (Alex's 10/12 rule: read-only tools never show a card).
    pub read_only_hint: bool,
}

impl ToolDef {
    pub fn to_openai_schema(&self) -> Value {
        let mut schema = self.input_schema.clone();
        if !schema.is_object() {
            schema = json!({"type": "object", "properties": {}});
        }
        json!({
            "type": "function",
            "function": {
                "name": self.name,
                "description": self.description,
                "parameters": schema,
            }
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct ClosedTools {
    exact: HashSet<String>,
    prefixes: Vec<String>,
    notes: HashMap<String, String>,
}

impl ClosedTools {
    /// Parses `model_options.closed_tools` and `model_options.closed_tools_notes` (patch 0024).
    pub fn from_model_options(opts: Option<&Value>) -> Self {
        let mut out = Self::default();
        let Some(map) = opts.and_then(Value::as_object) else { return out };
        if let Some(arr) = map.get("closed_tools").and_then(Value::as_array) {
            for item in arr.iter().take(MAX_CLOSED_TOOLS) {
                if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    if let Some(prefix) = s.strip_suffix('*') {
                        out.prefixes.push(prefix.to_string());
                    } else {
                        out.exact.insert(s.to_string());
                    }
                }
            }
        }
        if let Some(nmap) = map.get("closed_tools_notes").and_then(Value::as_object) {
            for (k, v) in nmap {
                if let Some(msg) = v.as_str() {
                    let clipped: String = msg.chars().take(600).collect();
                    out.notes.insert(k.clone(), clipped);
                }
            }
        }
        out
    }

    pub fn refusal_for(&self, tool_name: &str) -> Option<String> {
        let closed = self.exact.contains(tool_name) || self.prefixes.iter().any(|p| tool_name.starts_with(p));
        if !closed {
            return None;
        }
        if let Some(note) = self.notes.get(tool_name) {
            return Some(note.clone());
        }
        Some(format!(
            "Tool `{tool_name}` is closed for this turn (e.g. during a live voice call or restricted mode). \
             Answer directly without calling it."
        ))
    }
}

/// Validates and parses `guest_turn: {"tools": [...]}` (patch 0018, fail-closed on malformed payloads).
pub fn parse_guest_turn(raw: Option<&Value>) -> Result<Option<HashSet<String>>, String> {
    let Some(val) = raw else { return Ok(None) };
    let obj = val.as_object().ok_or_else(|| "invalid_guest_turn: must be an object".to_string())?;
    let list = obj
        .get("tools")
        .and_then(Value::as_array)
        .ok_or_else(|| "invalid_guest_turn: tools must be an array".to_string())?;
    if list.len() > MAX_GUEST_TOOLS {
        return Err(format!("invalid_guest_turn: too many tools (max {MAX_GUEST_TOOLS})"));
    }
    let mut allowed = HashSet::new();
    for item in list {
        let s = item.as_str().ok_or_else(|| "invalid_guest_turn: tool name must be a string".to_string())?;
        if s.starts_with("mcp__") || GUEST_NATIVE_TOOLS.contains(&s) {
            allowed.insert(s.to_string());
        } else {
            return Err(format!("invalid_guest_turn: disallowed tool `{s}`"));
        }
    }
    Ok(Some(allowed))
}

/// Determines whether `tool_name` is deferred behind `tool_search` according to `tools.tool_search.defer` (patch 0009).
pub fn is_deferred(tool_name: &str, defer_rules: &[String]) -> bool {
    if defer_rules.is_empty() {
        return false;
    }
    if matches!(tool_name, "tool_search" | "tool_describe" | "tool_call") {
        return false;
    }
    // Explicit `!name` opt-out keeps tool direct in view (patch 0009).
    let opt_out = format!("!{tool_name}");
    if defer_rules.iter().any(|r| r == &opt_out) {
        return false;
    }
    // Explicit name match defers the tool.
    if defer_rules.iter().any(|r| r == tool_name) {
        return true;
    }
    // MCP tools are deferred by default when `!bipagents` sentinel is present unless explicitly `!mcp__...` opted out.
    if tool_name.starts_with("mcp__") && defer_rules.iter().any(|r| r == "!bipagents") {
        return true;
    }
    false
}

/// Count-free `tool_search`, `tool_describe`, `tool_call` schemas (patch 0009: never embed dynamic tool counts!).
pub fn meta_search_tools() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "tool_search".into(),
            description: "Search additional deferred tools by keyword or server name when you need a capability not directly listed.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Keyword or capability to search for (or '*' to list categories)"}
                },
                "required": ["query"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: true,
        },
        ToolDef {
            name: "tool_describe".into(),
            description: "Read the exact parameter schema of a deferred tool before calling it via `tool_call`.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "Exact tool name returned by tool_search"}
                },
                "required": ["name"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: true,
        },
        ToolDef {
            name: "tool_call".into(),
            description: "Invoke a deferred tool by its exact name and JSON arguments object.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "Exact deferred tool name"},
                    "arguments": {"type": "object", "description": "JSON arguments for the tool"}
                },
                "required": ["name"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
            read_only_hint: false,
        },
    ]
}

#[derive(Debug, Clone)]
pub struct ResolvedToolset {
    /// Schemas sent directly to the LLM on normal calls (canonical `order_first` + alpha + previously-called tail).
    pub direct_schemas: Vec<Value>,
    /// Expanded schemas (direct + all deferred) used ONLY on patch-0010 `call_markup_only` retry.
    pub expanded_schemas: Vec<Value>,
    /// Lookup map for every tool in scope (direct + deferred).
    pub by_name: HashMap<String, ToolDef>,
    /// Deferred tool names (searchable via `tool_search`).
    pub deferred_names: HashSet<String>,
    /// All tool names valid for leaked-call recovery.
    pub all_names: HashSet<String>,
}

/// Assembles the canonical, cache-stable toolset for a turn:
/// - Applies `guest_turn` filter (patch 0018: only listed tools, all direct, zero meta-search tools).
/// - Suppresses built-in `message_agent` whenever an MCP `message_agent` exists (patch 0016).
/// - Orders direct tools with `tools.order_first` first, then alphabetical (patch 0022).
/// - Appends any deferred tools directly called in conversation history at the tail (patch 0035).
pub fn resolve_toolset(
    profile: &LoadedProfile,
    all_tools: Vec<ToolDef>,
    guest_allow: Option<&HashSet<String>>,
    history_called_tools: &HashSet<String>,
) -> ResolvedToolset {
    let mut by_name: HashMap<String, ToolDef> = HashMap::new();

    // Patch 0016: drop built-in `message_agent` whenever any MCP `message_agent` is offered.
    let has_mcp_message_agent = all_tools.iter().any(|t| t.name.starts_with("mcp__") && t.name.ends_with("__message_agent"));

    for tool in all_tools {
        if tool.name == "message_agent" && has_mcp_message_agent {
            continue;
        }
        if let Some(allowed) = guest_allow {
            if !allowed.contains(&tool.name) {
                continue;
            }
        }
        by_name.insert(tool.name.clone(), tool);
    }

    let mut direct_names: Vec<String> = Vec::new();
    let mut deferred_names: HashSet<String> = HashSet::new();

    if guest_allow.is_some() {
        // Guest turns expose ALL allowed tools directly (no tool_search indirection, patch 0018).
        direct_names.extend(by_name.keys().cloned());
    } else {
        for name in by_name.keys() {
            if is_deferred(name, &profile.defer_rules) {
                deferred_names.insert(name.clone());
            } else {
                direct_names.push(name.clone());
            }
        }
        if !deferred_names.is_empty() {
            for meta in meta_search_tools() {
                if !by_name.contains_key(&meta.name) {
                    direct_names.push(meta.name.clone());
                    by_name.insert(meta.name.clone(), meta);
                }
            }
        }
    }

    // Canonical prefix order: `tools.order_first` first (patch 0022), then alphabetical.
    let order_rank: HashMap<&str, usize> =
        profile.order_first.iter().enumerate().map(|(i, s)| (s.as_str(), i)).collect();
    direct_names.sort_by(|a, b| {
        let ra = order_rank.get(a.as_str()).copied().unwrap_or(usize::MAX);
        let rb = order_rank.get(b.as_str()).copied().unwrap_or(usize::MAX);
        ra.cmp(&rb).then_with(|| a.cmp(b))
    });
    direct_names.dedup();

    // Patch 0035: append deferred tools directly called in history at the TAIL (never shifts cached prefix!).
    let mut tail_called: Vec<String> = history_called_tools
        .iter()
        .filter(|n| deferred_names.contains(*n) && by_name.contains_key(*n))
        .cloned()
        .collect();
    tail_called.sort();

    let mut direct_schemas: Vec<Value> = direct_names
        .iter()
        .filter_map(|n| by_name.get(n).map(ToolDef::to_openai_schema))
        .collect();
    for n in &tail_called {
        if let Some(t) = by_name.get(n) {
            direct_schemas.push(t.to_openai_schema());
        }
    }

    // Expanded list for patch-0010 `call_markup_only` retry (same cached prefix + remaining deferred tools at tail).
    let mut expanded_schemas = direct_schemas.clone();
    let already: HashSet<&str> = direct_names.iter().chain(tail_called.iter()).map(String::as_str).collect();
    let mut rest_deferred: Vec<&String> = deferred_names.iter().filter(|n| !already.contains(n.as_str())).collect();
    rest_deferred.sort();
    for n in rest_deferred {
        if let Some(t) = by_name.get(n) {
            expanded_schemas.push(t.to_openai_schema());
        }
    }

    let all_names: HashSet<String> = by_name.keys().cloned().collect();
    ResolvedToolset { direct_schemas, expanded_schemas, by_name, deferred_names, all_names }
}

/// Executes `tool_search` across deferred tools without embedding dynamic tool counts in headings (patch 0009).
pub fn run_tool_search(toolset: &ResolvedToolset, query: &str) -> String {
    let q = query.trim().to_ascii_lowercase();
    let tokens: Vec<&str> = q.split_whitespace().filter(|w| !w.is_empty()).collect();

    let mut by_group: BTreeMap<String, Vec<(&str, &str)>> = BTreeMap::new();
    let mut names: Vec<&String> = toolset.deferred_names.iter().collect();
    names.sort();
    for name in names {
        let Some(def) = toolset.by_name.get(name) else { continue };
        let hay = format!("{} {}", def.name, def.description).to_ascii_lowercase();
        let matched = q.is_empty() || q == "*" || tokens.iter().all(|tok| hay.contains(tok));
        if !matched {
            continue;
        }
        let group = if let Some(rest) = def.name.strip_prefix("mcp__") {
            rest.split("__").next().unwrap_or("tools").to_string()
        } else {
            "core".to_string()
        };
        let short_desc = def.description.split('\n').next().unwrap_or("").trim();
        by_group.entry(group).or_default().push((def.name.as_str(), short_desc));
    }

    if by_group.is_empty() {
        return format!("No deferred tools matched `{query}`.");
    }
    let mut out = String::new();
    for (group, items) in by_group {
        // Count-free heading (patch 0009): never write `bipagents tools (36):`
        out.push_str(&format!("{group} tools:\n"));
        for (name, desc) in items {
            let short: String = desc.chars().take(120).collect();
            out.push_str(&format!("- `{name}`: {short}\n"));
        }
    }
    out
}

pub fn run_tool_describe(toolset: &ResolvedToolset, name: &str) -> String {
    match toolset.by_name.get(name) {
        Some(def) => serde_json::to_string_pretty(&json!({
            "name": def.name,
            "description": def.description,
            "parameters": def.input_schema,
        }))
        .unwrap_or_default(),
        None => format!("Unknown tool `{name}`."),
    }
}

/// Scrubs vault secrets from ANY tool result in raw, single-JSON-escaped, and double-JSON-escaped forms (patch 0013).
pub fn scrub_vault_secrets(text: &str, secrets: &[String]) -> String {
    if text.is_empty() || secrets.is_empty() {
        return text.to_string();
    }
    let mut out = text.to_string();
    for secret in secrets {
        if secret.len() < 4 {
            continue;
        }
        let forms = escaped_forms(secret);
        for form in forms {
            if !form.is_empty() && out.contains(&form) {
                out = out.replace(&form, REDACTED_SECRET);
            }
        }
    }
    out
}

fn escaped_forms(secret: &str) -> Vec<String> {
    let mut out = Vec::with_capacity(5);
    out.push(secret.to_string());
    if let Ok(s1) = serde_json::to_string(secret) {
        let inner1 = s1.trim_matches('"').to_string();
        if inner1 != secret {
            out.push(inner1.clone());
        }
        if let Ok(s2) = serde_json::to_string(&inner1) {
            let inner2 = s2.trim_matches('"').to_string();
            if !out.contains(&inner2) {
                out.push(inner2);
            }
        }
    }
    let url_enc = percent_encoding::utf8_percent_encode(secret, percent_encoding::NON_ALPHANUMERIC).to_string();
    if !url_enc.is_empty() && !out.contains(&url_enc) {
        out.push(url_enc);
    }
    out
}

/// Recursively scrubs vault secrets from all strings inside a JSON value (used for `todo.updated`, patch 0026).
pub fn scrub_json_value(val: &Value, secrets: &[String]) -> Value {
    if secrets.is_empty() {
        return val.clone();
    }
    match val {
        Value::String(s) => Value::String(scrub_vault_secrets(s, secrets)),
        Value::Array(arr) => Value::Array(arr.iter().map(|v| scrub_json_value(v, secrets)).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), scrub_json_value(v, secrets)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Helper to parse JSON arguments string into a `serde_json::Map`.
pub fn parse_args_map(raw: &str) -> Map<String, Value> {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    }
}
