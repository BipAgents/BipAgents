//! Native Rust built-in tools replacing Hermes' Python core tools:
//! `web_search`, `web_extract`, `terminal` (Podman + TZ [0008] + OOM detection [0031]),
//! `read_file`, `write_file`, `patch`, `search_files`, `memory`, `session_search`,
//! `todo_list` (emits `todo.updated` [0026]), `skills_list`, `skill_view`, `skill_manage`,
//! `clarify`, `vision_analyze`, `image_generate`, and `browser_vault` (delegated to `browser_vault.rs`).

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde_json::{json, Map, Value};
use tokio::process::Command;

use super::profile::{load_skills, read_memory_entries, write_memory_entries, LoadedProfile};
use super::state_db::StateDb;
use super::tools::{ToolDef, ToolSource};

const MEMORY_STOPPED_NOTE: &str = "\n[System: Only that command was stopped because the place ran out of memory. \
    Do not retry the same heavy command; tell the user briefly and propose a lighter approach.]";

/// Returns the core built-in tool definitions enabled for `profile` (honoring `disabled_toolsets`, `browser_vault_only`,
/// and `image_endpoint` presence so 0 tokens are wasted on unused tools).
pub fn builtin_tool_defs(profile: &LoadedProfile) -> Vec<ToolDef> {
    let mut tools = Vec::new();
    let disabled = |ts: &str| profile.disabled_toolsets.contains(ts);

    if !disabled("web") {
        tools.push(ToolDef {
            name: "web_search".into(),
            description: "Search the public web for up-to-date facts, pages, prices, or news.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Search query"},
                    "limit": {"type": "integer", "description": "Maximum results (default 5)"}
                },
                "required": ["query"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
        });
        tools.push(ToolDef {
            name: "web_extract".into(),
            description: "Fetch and extract readable plain text from one or more public HTTP(S) URLs.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "urls": {"type": "array", "items": {"type": "string"}, "description": "URLs to read"},
                    "url": {"type": "string", "description": "Single URL to read"}
                }
            }),
            source: ToolSource::Builtin,
            untrusted: false,
        });
    }

    if !disabled("terminal") {
        tools.push(ToolDef {
            name: "terminal".into(),
            description: "Run a shell command in the agent's sandboxed workspace.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string", "description": "Shell command to execute"},
                    "timeout": {"type": "integer", "description": "Timeout in seconds (default 60)"}
                },
                "required": ["command"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
        });
    }

    if !disabled("file") {
        tools.push(ToolDef {
            name: "read_file".into(),
            description: "Read text from a file in the agent's workspace.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "offset": {"type": "integer"},
                    "limit": {"type": "integer"}
                },
                "required": ["path"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
        });
        tools.push(ToolDef {
            name: "write_file".into(),
            description: "Create or overwrite a text file in the agent's workspace.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "content": {"type": "string"}
                },
                "required": ["path", "content"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
        });
        tools.push(ToolDef {
            name: "patch".into(),
            description: "Replace an exact substring inside a workspace file.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "old_string": {"type": "string"},
                    "new_string": {"type": "string"}
                },
                "required": ["path", "old_string", "new_string"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
        });
        tools.push(ToolDef {
            name: "search_files".into(),
            description: "Search for a text or regex pattern inside workspace files.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string"},
                    "path": {"type": "string"}
                },
                "required": ["pattern"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
        });
    }

    if !disabled("memory") {
        tools.push(ToolDef {
            name: "memory".into(),
            description: "Persist durable facts in MEMORY.md or user preferences in USER.md (actions: add, replace, remove).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["add", "replace", "remove"]},
                    "target": {"type": "string", "enum": ["memory", "user"]},
                    "content": {"type": "string"},
                    "old_text": {"type": "string"}
                },
                "required": ["action", "target"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
        });
    }

    tools.push(ToolDef {
        name: "session_search".into(),
        description: "Search past conversations of this agent by keyword.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "query": {"type": "string"},
                "limit": {"type": "integer"}
            },
            "required": ["query"]
        }),
        source: ToolSource::Builtin,
        untrusted: false,
    });

    tools.push(ToolDef {
        name: "todo_list".into(),
        description: "Track multi-step task progress shown live to the user.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "todos": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": {"type": "string"},
                            "content": {"type": "string"},
                            "status": {"type": "string", "enum": ["pending", "in_progress", "completed", "cancelled"]}
                        },
                        "required": ["content", "status"]
                    }
                }
            },
            "required": ["todos"]
        }),
        source: ToolSource::Builtin,
        untrusted: false,
    });

    tools.push(ToolDef {
        name: "skills_list".into(),
        description: "List available skill guides for this agent.".into(),
        input_schema: json!({"type": "object", "properties": {}}),
        source: ToolSource::Builtin,
        untrusted: false,
    });
    tools.push(ToolDef {
        name: "skill_view".into(),
        description: "Read the full instructions of a skill by name.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {"name": {"type": "string"}},
            "required": ["name"]
        }),
        source: ToolSource::Builtin,
        untrusted: false,
    });
    tools.push(ToolDef {
        name: "skill_manage".into(),
        description: "Create, update, or delete a custom skill in the agent's profile.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["create", "edit", "delete"]},
                "name": {"type": "string"},
                "content": {"type": "string"}
            },
            "required": ["action", "name"]
        }),
        source: ToolSource::Builtin,
        untrusted: false,
    });

    tools.push(ToolDef {
        name: "clarify".into(),
        description: "Ask the user a clarifying question (with optional multiple-choice buttons) and wait for their answer.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "question": {"type": "string"},
                "choices": {"type": "array", "items": {"type": "string"}}
            },
            "required": ["question"]
        }),
        source: ToolSource::Builtin,
        untrusted: false,
    });

    // Browser vault tool (patch 0007: available even when Hermes' built-in browser tools are omitted).
    if !disabled("browser") && profile.browser_vault_only {
        tools.push(ToolDef {
            name: "browser_vault".into(),
            description: "List saved vault labels or fill a saved login/contact entry directly into the visible browser without seeing secrets.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["list", "fill"]},
                    "item_id": {"type": "string", "description": "Vault item ID or label to fill"}
                },
                "required": ["action"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
        });
    }

    if profile.model.supports_vision || profile.vision_model.is_some() {
        tools.push(ToolDef {
            name: "vision_analyze".into(),
            description: "Analyze an image URL or local image path and answer a question about it.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "image_url": {"type": "string"},
                    "question": {"type": "string"}
                },
                "required": ["image_url", "question"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
        });
    }

    // Only expose `image_generate` when an image generation model is configured (0 wasted tokens otherwise!).
    if profile.image_endpoint.is_some() {
        tools.push(ToolDef {
            name: "image_generate".into(),
            description: "Generate an image from a text prompt using the configured image model.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "prompt": {"type": "string"},
                    "size": {"type": "string"}
                },
                "required": ["prompt"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
        });
    }

    if !disabled("delegation") {
        tools.push(ToolDef {
            name: "delegate_task".into(),
            description: "Delegate a self-contained sub-task to a focused child run and return its final summary.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "goal": {"type": "string", "description": "Clear goal for the sub-agent"},
                    "context": {"type": "string", "description": "Relevant background context"},
                    "max_turns": {"type": "integer", "description": "Optional step cap (default 12, max 30)"}
                },
                "required": ["goal"]
            }),
            source: ToolSource::Builtin,
            untrusted: false,
        });
    }

    tools
}

/// Web search: Brave / Tavily / Exa when API key is present in `.env`, otherwise DuckDuckGo HTML fallback.
pub async fn exec_web_search(http: &reqwest::Client, profile: &LoadedProfile, args: &Map<String, Value>) -> Result<String, String> {
    let query = args.get("query").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
        .ok_or("web_search: missing `query`")?;
    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(5).clamp(1, 10) as usize;

    // 1. Brave Search API if configured
    if let Some(key) = profile.env.get("BRAVE_API_KEY").filter(|k| !k.is_empty()) {
        let resp = http
            .get("https://api.search.brave.com/res/v1/web/search")
            .query(&[("q", query), ("count", &limit.to_string())])
            .header("X-Subscription-Token", key)
            .header("Accept", "application/json")
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| format!("brave search failed: {e}"))?;
        if resp.status().is_success() {
            let v: Value = resp.json().await.map_err(|e| e.to_string())?;
            let results: Vec<Value> = v
                .get("web")
                .and_then(|w| w.get("results"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .take(limit)
                        .map(|r| {
                            json!({
                                "title": r.get("title").and_then(Value::as_str).unwrap_or(""),
                                "url": r.get("url").and_then(Value::as_str).unwrap_or(""),
                                "snippet": r.get("description").and_then(Value::as_str).unwrap_or(""),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            return Ok(serde_json::to_string_pretty(&json!({"results": results})).unwrap_or_default());
        }
    }

    // 2. Tavily API if configured
    if let Some(key) = profile.env.get("TAVILY_API_KEY").filter(|k| !k.is_empty()) {
        let resp = http
            .post("https://api.tavily.com/search")
            .timeout(Duration::from_secs(20))
            .json(&json!({"api_key": key, "query": query, "max_results": limit}))
            .send()
            .await
            .map_err(|e| format!("tavily search failed: {e}"))?;
        if resp.status().is_success() {
            let v: Value = resp.json().await.map_err(|e| e.to_string())?;
            return Ok(serde_json::to_string_pretty(&v).unwrap_or_default());
        }
    }

    // 3. Keyless DuckDuckGo HTML fallback
    let resp = http
        .post("https://html.duckduckgo.com/html/")
        .header("User-Agent", "Mozilla/5.0 (compatible; BipAgents/1.2)")
        .form(&[("q", query)])
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| format!("web_search request failed: {e}"))?;
    let html = resp.text().await.map_err(|e| e.to_string())?;
    let link_re = Regex::new(r#"(?is)<a[^>]*class="result__a"[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#).unwrap();
    let snip_re = Regex::new(r#"(?is)<a[^>]*class="result__snippet"[^>]*>(.*?)</a>"#).unwrap();
    let snips: Vec<String> = snip_re.captures_iter(&html).map(|c| strip_html(&c[1])).collect();

    let mut results = Vec::new();
    for (idx, cap) in link_re.captures_iter(&html).take(limit).enumerate() {
        let mut href = cap[1].to_string();
        if let Some(u) = href.split("uddg=").nth(1) {
            let raw = u.split('&').next().unwrap_or(u);
            href = percent_encoding::percent_decode_str(raw).decode_utf8_lossy().into_owned();
        }
        results.push(json!({
            "title": strip_html(&cap[2]),
            "url": href,
            "snippet": snips.get(idx).cloned().unwrap_or_default(),
        }));
    }
    Ok(serde_json::to_string_pretty(&json!({"query": query, "results": results})).unwrap_or_default())
}

/// Returns true if `ip` is loopback, private, link-local, CGNAT/Tailscale (100.64.0.0/10), unspecified, or multicast.
pub fn is_private_or_local_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || (o[0] == 100 && (o[1] & 0b1100_0000) == 64) // 100.64.0.0/10 CGNAT / Tailscale
                || o[0] == 0
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_private_or_local_ip(std::net::IpAddr::V4(mapped));
            }
            let seg0 = v6.segments()[0];
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg0 & 0xfe00) == 0xfc00 // Unique local fc00::/7
                || (seg0 & 0xffc0) == 0xfe80 // Link-local fe80::/10
        }
    }
}

/// Validates that `raw_url` is a public HTTP(S) URL whose host and resolved DNS records are non-private (SSRF guard).
pub async fn validate_public_url(raw_url: &str) -> Result<url::Url, String> {
    let parsed = url::Url::parse(raw_url).map_err(|e| format!("invalid url `{raw_url}`: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("only http(s) URLs are allowed".into());
    }
    let host = parsed.host_str().ok_or("URL missing host")?.trim_matches(['[', ']']);
    let low = host.to_ascii_lowercase();
    if low == "localhost" || low.ends_with(".localhost") || low.ends_with(".local") || low.ends_with(".internal") || low.ends_with(".ts.net") {
        return Err("local/private network URLs are blocked".into());
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        if is_private_or_local_ip(ip) {
            return Err("local/private IP addresses are blocked".into());
        }
        return Ok(parsed);
    }
    let port = parsed.port_or_known_default().unwrap_or(80);
    if let Ok(addrs) = tokio::net::lookup_host((host, port)).await {
        for addr in addrs {
            if is_private_or_local_ip(addr.ip()) {
                return Err("URL resolved to a local/private network address and was blocked".into());
            }
        }
    }
    Ok(parsed)
}

pub async fn exec_web_extract(http: &reqwest::Client, args: &Map<String, Value>) -> Result<String, String> {
    let mut urls: Vec<String> = args
        .get("urls")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    if let Some(u) = args.get("url").and_then(Value::as_str) {
        urls.push(u.to_string());
    }
    if urls.is_empty() {
        return Err("web_extract: missing `url` or `urls`".into());
    }
    let mut out = Vec::new();
    for raw_url in urls.into_iter().take(3) {
        if let Err(why) = validate_public_url(&raw_url).await {
            out.push(json!({"url": raw_url, "error": why}));
            continue;
        }
        match http
            .get(raw_url.as_str())
            .header("User-Agent", "Mozilla/5.0 (compatible; BipAgents/1.2)")
            .timeout(Duration::from_secs(20))
            .send()
            .await
        {
            Ok(resp) => {
                // Re-check final URL after any HTTP redirect to prevent redirect-to-loopback SSRF!
                if let Err(why) = validate_public_url(resp.url().as_str()).await {
                    out.push(json!({"url": raw_url, "error": why}));
                    continue;
                }
                let status = resp.status().as_u16();
                let body = resp.text().await.unwrap_or_default();
                let clean = strip_html(&body);
                let clipped: String = clean.chars().take(16_000).collect();
                out.push(json!({"url": raw_url, "status": status, "text": clipped}));
            }
            Err(e) => out.push(json!({"url": raw_url, "error": e.to_string()})),
        }
    }
    Ok(serde_json::to_string_pretty(&json!({"pages": out})).unwrap_or_default())
}

fn strip_html(html: &str) -> String {
    let no_script = Regex::new(r"(?is)<(script|style|noscript)[^>]*>.*?</(script|style|noscript)>").unwrap();
    let s = no_script.replace_all(html, " ");
    let tags = Regex::new(r"(?is)<[^>]+>").unwrap();
    let s = tags.replace_all(&s, " ");
    let s = s
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ");
    let ws = Regex::new(r"\s+").unwrap();
    ws.replace_all(s.trim(), " ").into_owned()
}

/// Executes a shell command in the agent's workspace or Podman sandbox container with `TZ=<zone>` (patch 0008)
/// and cgroup / seat-agent OOM detection (patch 0031).
pub async fn exec_terminal(profile: &LoadedProfile, args: &Map<String, Value>) -> Result<String, String> {
    let command = args.get("command").and_then(Value::as_str).ok_or("terminal: missing `command`")?;
    let timeout_secs = args.get("timeout").and_then(Value::as_u64).unwrap_or(60).clamp(1, 300);
    let started_at = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64();

    let tz_quoted = shlex::try_quote(&profile.timezone).unwrap_or_else(|_| "UTC".into());
    let wrapped = format!("export TZ={tz_quoted}; {command}");

    // Security invariant (Condition 2): on the offer or any sandboxed/isolated place, terminal commands
    // MUST ALWAYS run inside the Podman sandbox container — NEVER fall back to the host shell!
    let must_sandbox = profile.terminal.backend == "docker"
        || profile.sandboxed
        || profile.isolated
        || crate::handover::on_offer();

    let mut cmd = if must_sandbox {
        if profile.terminal.docker_image.trim().is_empty() {
            return Err("terminal: sandbox container image is not configured; host shell execution is forbidden".into());
        }
        let mut c = Command::new(&profile.terminal.docker_binary);
        c.args([
            "run",
            "--rm",
            "--init",
            "--label",
            "hermes-agent=1",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges",
        ]);
        if let Some(net) = &profile.terminal.docker_network {
            c.args(["--network", net]);
        }
        for vol in &profile.terminal.docker_volumes {
            c.args(["-v", vol]);
        }
        for (k, v) in &profile.terminal.docker_env {
            c.args(["-e", &format!("{k}={v}")]);
        }
        c.args(["-e", &format!("TZ={}", profile.timezone)]);
        for extra in &profile.terminal.docker_extra_args {
            c.arg(extra);
        }
        c.arg(&profile.terminal.docker_image);
        c.args(["sh", "-c", &wrapped]);
        c
    } else {
        let _ = std::fs::create_dir_all(&profile.terminal.cwd);
        let mut c = Command::new("sh");
        c.arg("-c").arg(&wrapped).current_dir(&profile.terminal.cwd).env("TZ", &profile.timezone);
        c
    };

    let out = tokio::time::timeout(Duration::from_secs(timeout_secs), cmd.output())
        .await
        .map_err(|_| format!("command timed out after {timeout_secs}s"))?
        .map_err(|e| format!("failed to run command: {e}"))?;

    let code = out.status.code().unwrap_or(-1);
    let mut combined = String::new();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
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

    // Patch 0031: detect OOM kills via exit 137 or `/run/bipagents/stopped/<uid>.json`.
    if code == 137 || seat_stopped_since(started_at) {
        clipped.push_str(MEMORY_STOPPED_NOTE);
    }
    Ok(format!("exit_code: {code}\n{clipped}"))
}

fn seat_stopped_since(started_at: f64) -> bool {
    let uid = unsafe { libc::geteuid() };
    let path = format!("/run/bipagents/stopped/{uid}.json");
    let Ok(raw) = std::fs::read_to_string(path) else { return false };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else { return false };
    v.get("at").and_then(Value::as_f64).is_some_and(|at| at >= started_at - 1.0)
}

fn resolve_workspace_path(profile: &LoadedProfile, raw: &str) -> Result<PathBuf, String> {
    let root = &profile.terminal.cwd;
    let _ = std::fs::create_dir_all(root);
    let canon_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.clone());
    let candidate = if Path::new(raw).is_absolute() { PathBuf::from(raw) } else { canon_root.join(raw) };
    // Prevent escaping the workspace root via `..`
    let mut normalized = PathBuf::new();
    for comp in candidate.components() {
        match comp {
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            std::path::Component::CurDir => {}
            other => normalized.push(other.as_os_str()),
        }
    }
    if !normalized.starts_with(&canon_root) {
        return Err(format!("path `{raw}` escapes the agent workspace"));
    }
    // Symlink-escape guard: canonicalize the deepest existing ancestor and verify it remains inside `canon_root`.
    let mut probe = normalized.as_path();
    while !probe.exists() {
        match probe.parent() {
            Some(p) => probe = p,
            None => break,
        }
    }
    if probe.exists() {
        let canon_probe = std::fs::canonicalize(probe).map_err(|e| format!("invalid path `{raw}`: {e}"))?;
        if !canon_probe.starts_with(&canon_root) {
            return Err(format!("path `{raw}` resolves outside the agent workspace via symlink"));
        }
    }
    Ok(normalized)
}

pub fn exec_read_file(profile: &LoadedProfile, args: &Map<String, Value>) -> Result<String, String> {
    let raw = args.get("path").and_then(Value::as_str).ok_or("read_file: missing `path`")?;
    let path = resolve_workspace_path(profile, raw)?;
    let text = std::fs::read_to_string(&path).map_err(|e| format!("read_file failed: {e}"))?;
    let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(400) as usize;
    let lines: Vec<&str> = text.lines().skip(offset).take(limit).collect();
    Ok(lines.join("\n"))
}

pub fn exec_write_file(profile: &LoadedProfile, args: &Map<String, Value>) -> Result<String, String> {
    let raw = args.get("path").and_then(Value::as_str).ok_or("write_file: missing `path`")?;
    let content = args.get("content").and_then(Value::as_str).ok_or("write_file: missing `content`")?;
    let path = resolve_workspace_path(profile, raw)?;
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, content).map_err(|e| format!("write_file failed: {e}"))?;
    Ok(format!("Wrote {} bytes to {raw}", content.len()))
}

pub fn exec_patch_file(profile: &LoadedProfile, args: &Map<String, Value>) -> Result<String, String> {
    let raw = args.get("path").and_then(Value::as_str).ok_or("patch: missing `path`")?;
    let old_s = args.get("old_string").and_then(Value::as_str).ok_or("patch: missing `old_string`")?;
    let new_s = args.get("new_string").and_then(Value::as_str).ok_or("patch: missing `new_string`")?;
    let path = resolve_workspace_path(profile, raw)?;
    let text = std::fs::read_to_string(&path).map_err(|e| format!("patch read failed: {e}"))?;
    if !text.contains(old_s) {
        return Err("patch: `old_string` not found in file".into());
    }
    let updated = text.replacen(old_s, new_s, 1);
    std::fs::write(&path, updated).map_err(|e| format!("patch write failed: {e}"))?;
    Ok(format!("Patched {raw}"))
}

pub fn exec_search_files(profile: &LoadedProfile, args: &Map<String, Value>) -> Result<String, String> {
    let pattern = args.get("pattern").and_then(Value::as_str).ok_or("search_files: missing `pattern`")?;
    let re = Regex::new(pattern).map_err(|e| format!("invalid regex: {e}"))?;
    let sub = args.get("path").and_then(Value::as_str).unwrap_or(".");
    let root = resolve_workspace_path(profile, sub)?;
    let mut hits = Vec::new();
    walk_search(&root, &root, &re, &mut hits);
    if hits.is_empty() {
        Ok("No matches found.".into())
    } else {
        Ok(hits.join("\n"))
    }
}

fn walk_search(root: &Path, dir: &Path, re: &Regex, hits: &mut Vec<String>) {
    if hits.len() >= 100 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            walk_search(root, &p, re, hits);
        } else if let Ok(text) = std::fs::read_to_string(&p) {
            let rel = p.strip_prefix(root).unwrap_or(&p).display().to_string();
            for (idx, line) in text.lines().enumerate() {
                if re.is_match(line) {
                    hits.push(format!("{rel}:{}: {}", idx + 1, line.chars().take(160).collect::<String>()));
                    if hits.len() >= 100 {
                        return;
                    }
                }
            }
        }
    }
}

pub fn exec_memory(profile: &LoadedProfile, args: &Map<String, Value>, guest_turn: bool) -> Result<String, String> {
    if guest_turn {
        return Err("Memory modification is disabled during guest turns.".into());
    }
    let action = args.get("action").and_then(Value::as_str).ok_or("memory: missing `action`")?;
    let target = args.get("target").and_then(Value::as_str).unwrap_or("memory");
    let (file, limit) = match target {
        "user" => {
            if !profile.user_profile_enabled {
                return Err("USER.md profile is disabled for this agent.".into());
            }
            ("USER.md", profile.user_char_limit)
        }
        _ => ("MEMORY.md", profile.memory_char_limit),
    };
    let mut entries = read_memory_entries(&profile.profile_dir, file);
    match action {
        "add" => {
            let content = args.get("content").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                .ok_or("memory add: missing `content`")?;
            if !entries.iter().any(|e| e == content) {
                entries.push(content.to_string());
            }
            write_memory_entries(&profile.profile_dir, file, &entries, limit)?;
            Ok(format!("Added entry to {file} ({} entries total).", entries.len()))
        }
        "replace" => {
            let old = args.get("old_text").and_then(Value::as_str).ok_or("memory replace: missing `old_text`")?;
            let content = args.get("content").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                .ok_or("memory replace: missing `content`")?;
            let pos = entries.iter().position(|e| e.contains(old)).ok_or("memory replace: entry not found")?;
            entries[pos] = content.to_string();
            write_memory_entries(&profile.profile_dir, file, &entries, limit)?;
            Ok(format!("Replaced entry in {file}."))
        }
        "remove" => {
            let old = args.get("old_text").or_else(|| args.get("content")).and_then(Value::as_str)
                .ok_or("memory remove: missing `old_text`")?;
            let before = entries.len();
            entries.retain(|e| !e.contains(old));
            if entries.len() == before {
                return Err("memory remove: entry not found".into());
            }
            write_memory_entries(&profile.profile_dir, file, &entries, limit)?;
            Ok(format!("Removed entry from {file} ({} remaining).", entries.len()))
        }
        other => Err(format!("memory: unknown action `{other}`")),
    }
}

pub fn exec_session_search(db: &StateDb, current_session: &str, args: &Map<String, Value>) -> Result<String, String> {
    let query = args.get("query").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
        .ok_or("session_search: missing `query`")?;
    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(10) as usize;
    let hits = db.search_messages(query, Some(current_session), limit).map_err(|e| e.to_string())?;
    Ok(serde_json::to_string_pretty(&json!({"results": hits})).unwrap_or_default())
}

pub fn exec_skills_list(profile: &LoadedProfile) -> String {
    let skills = load_skills(profile);
    let arr: Vec<Value> = skills
        .into_iter()
        .map(|s| json!({"name": s.name, "category": s.category, "optional": s.optional, "description": s.description}))
        .collect();
    serde_json::to_string_pretty(&json!({"skills": arr})).unwrap_or_default()
}

pub fn exec_skill_view(profile: &LoadedProfile, args: &Map<String, Value>) -> Result<String, String> {
    let name = args.get("name").and_then(Value::as_str).ok_or("skill_view: missing `name`")?;
    let skills = load_skills(profile);
    let found = skills.into_iter().find(|s| s.name == name).ok_or_else(|| format!("Skill `{name}` not found"))?;
    std::fs::read_to_string(&found.path).map_err(|e| e.to_string())
}

pub fn exec_skill_manage(profile: &LoadedProfile, args: &Map<String, Value>, guest_turn: bool) -> Result<String, String> {
    if guest_turn {
        return Err("Skills cannot be modified during guest turns.".into());
    }
    let action = args.get("action").and_then(Value::as_str).ok_or("skill_manage: missing `action`")?;
    let name = args.get("name").and_then(Value::as_str).ok_or("skill_manage: missing `name`")?;
    if name.contains('/') || name.contains("..") || name.is_empty() {
        return Err("invalid skill name".into());
    }
    let dir = profile.profile_dir.join("skills").join(name);
    match action {
        "create" | "edit" => {
            let content = args.get("content").and_then(Value::as_str).ok_or("skill_manage: missing `content`")?;
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            std::fs::write(dir.join("SKILL.md"), content).map_err(|e| e.to_string())?;
            Ok(format!("Saved skill `{name}`."))
        }
        "delete" => {
            if dir.is_dir() {
                std::fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
            }
            Ok(format!("Deleted skill `{name}`."))
        }
        other => Err(format!("skill_manage: unknown action `{other}`")),
    }
}

pub async fn exec_vision_analyze(
    http: &reqwest::Client,
    profile: &LoadedProfile,
    args: &Map<String, Value>,
) -> Result<String, String> {
    let raw_image = args.get("image_url").and_then(Value::as_str).ok_or("vision_analyze: missing `image_url`")?;
    let question = args.get("question").and_then(Value::as_str).unwrap_or("Describe this image accurately.");

    // Security: validate public URL (SSRF guard) or confine local file paths to the agent's workspace!
    let image_url = if raw_image.starts_with("data:") {
        raw_image.to_string()
    } else if raw_image.starts_with("http://") || raw_image.starts_with("https://") {
        validate_public_url(raw_image).await?;
        raw_image.to_string()
    } else {
        let path = resolve_workspace_path(profile, raw_image)?;
        let bytes = std::fs::read(&path).map_err(|e| format!("vision_analyze read failed: {e}"))?;
        let mime = if raw_image.ends_with(".png") {
            "image/png"
        } else if raw_image.ends_with(".webp") {
            "image/webp"
        } else {
            "image/jpeg"
        };
        use base64::Engine;
        format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(&bytes))
    };

    let ep = profile.vision_model.as_ref().unwrap_or(&profile.model);
    let url = format!("{}/chat/completions", ep.base_url.trim_end_matches('/'));
    let payload = json!({
        "model": ep.model,
        "messages": [{
            "role": "user",
            "content": [
                {"type": "text", "text": question},
                {"type": "image_url", "image_url": {"url": image_url}}
            ]
        }]
    });
    let mut req = http.post(&url).timeout(Duration::from_secs(60)).json(&payload);
    if !ep.api_key.is_empty() {
        req = req.header("Authorization", format!("Bearer {}", ep.api_key));
    }
    let resp = req.send().await.map_err(|e| format!("vision request failed: {e}"))?;
    let val: Value = resp.json().await.map_err(|e| e.to_string())?;
    let text = val
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("");
    Ok(text.to_string())
}

pub async fn exec_image_generate(
    http: &reqwest::Client,
    profile: &LoadedProfile,
    args: &Map<String, Value>,
) -> Result<String, String> {
    let ep = profile.image_endpoint.as_ref().ok_or("image_generate: no image generation model configured")?;
    let prompt = args.get("prompt").and_then(Value::as_str).ok_or("image_generate: missing `prompt`")?;
    let size = args.get("size").and_then(Value::as_str).unwrap_or("1024x1024");
    let url = format!("{}/images/generations", ep.base_url.trim_end_matches('/'));
    let resp = http
        .post(&url)
        .header("Authorization", format!("Bearer {}", ep.api_key))
        .timeout(Duration::from_secs(90))
        .json(&json!({"model": ep.model, "prompt": prompt, "size": size, "n": 1}))
        .send()
        .await
        .map_err(|e| format!("image_generate failed: {e}"))?;
    let val: Value = resp.json().await.map_err(|e| e.to_string())?;
    Ok(serde_json::to_string_pretty(&val).unwrap_or_default())
}
